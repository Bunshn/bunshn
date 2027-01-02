//! OpenCode through its HTTP API (see docs/agents/providers/opencode-http.md): one private
//! `opencode serve` per active thread on 127.0.0.1 with a random password, sessions and prompts
//! over JSON requests, progress from the `/api/event` stream. Unlike `opencode acp` this lists
//! every agent (plugin agents and subagents too) and can send a prompt to a subagent.

use crate::limited::Lines;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsString,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU16, AtomicU64, Ordering},
    },
    time::Duration,
};

use bunshn_protocol::{
    AgentInfo, ApprovalDecision, ApprovalId, Effort, EphemeralEvent, Event, GoalStatus, ModelInfo,
    PermissionMode, ProjectId, ProtoError, Provider, Role, ThreadId, ThreadStatus, ToolServer,
    TurnId, Usage,
};
use serde_json::{Value, json};
use tokio::{io::BufReader, process::Command, sync::oneshot};

use crate::{
    acp_adapter::{approval_json, changes_input, input_json, pick_mode, summarize},
    allowed::{Call, without},
    checkpoint::fail_turn,
    goalcheck::{self, Judge, Rounds},
    http::{Endpoint, base64},
    limits::{only_reads, permits},
    opencode_asks::{self, ASK, Asks, NotInForce},
    project_trust,
    provider::{
        Before, Left, ProviderAdapter, compacted, idle_since, is_compact, plan_mode, still_running,
        tool_state, unused,
    },
    store::{Store, ThreadCtx, bad, internal, lock},
};

const NAME: &str = "opencode";
/// What the user said "Always" to for a tool of a plugin or tool server: the permission mode, where
/// the tool is from, and the tool.
type Allowed = (PermissionMode, String, String);

/// Inputs of subagents' running calls remembered for their questions.
const BELOW_MAX: usize = 256;

/// Event ids remembered to drop the duplicates the stream sometimes sends.
const SEEN_MAX: usize = 512;

struct Tool {
    name: String,
    input: Value,
    started: bool,
    finished: bool,
}

/// Whether an error is a limit of the account's plan or budget ("provider.go-limit"), not one that
/// passes within a minute.
fn usage_limit(error: &Value) -> bool {
    error["type"].as_str().is_some_and(|t| {
        t.starts_with("provider.")
            && t.ends_with("-limit")
            && !t.contains("rate")
            && !t.contains("context")
    })
}

#[derive(Default)]
struct St {
    /// The permission mode the agent is in, and the one the server was started for.
    mode: PermissionMode,
    base: PermissionMode,
    session_id: Option<String>,
    /// Sub-sessions the agent started (subagents); their tools and approvals are shown too.
    children: HashSet<String>,
    seen: VecDeque<String>,
    turn: Option<TurnId>,
    /// A step of the turn has started, so its prompt was read: the next one steers.
    stepped: bool,
    /// The last step failed at a usage limit; `waits`: OpenCode tries again by itself.
    limit: bool,
    waits: bool,
    /// Messages that steer the turn and that the agent has not read yet, by their id.
    steers: Vec<String>,
    /// The execution is over and the turn waits for a steer to start the next one: which of the
    /// `ends` this is.
    over: Option<u64>,
    ends: u64,
    /// The turn compacts the conversation.
    compacting: bool,
    /// The turn works on this goal.
    goal: Option<Rounds>,
    interrupting: bool,
    denied: bool,
    error: Option<String>,
    /// Approval -> (session, permission request id, what an "Always" to it allows where Bunshn
    /// keeps that itself).
    pending: HashMap<ApprovalId, (String, String, Option<Allowed>)>,
    /// Whether the check of plugins' tools is in force, once that was looked at.
    asks: Option<bool>,
    /// The names of the plugins beside it.
    plugins: Vec<String>,
    /// Why Bunshn ended the server.
    ended: Option<String>,
    /// The server is gone.
    exited: bool,
    /// The plugins changed before the check was first looked at.
    changed: bool,
    tools: HashMap<String, Tool>,
    /// The inputs of subagents' running calls, with or without a turn: a question can come when
    /// `tools` no longer has its call. By session and call: two sessions can count alike.
    below: HashMap<(String, String), Value>,
    /// The assistant text being streamed: `(message id, text so far)`.
    msg: Option<(String, String)>,
    input_tokens: u64,
    output_tokens: u64,
    cost: f64,
    context: Option<u64>,
    agents: Vec<AgentInfo>,
    agent: Option<String>,
    models: Vec<ModelInfo>,
    model: Option<String>,
    /// Per model id: context window and offered variants.
    limits: HashMap<String, (Option<u64>, Vec<String>)>,
}

struct Session {
    generation: u64,
    thread_id: ThreadId,
    model: Option<String>,
    /// It runs `LIMITED`, for `Thread.tools`.
    limited: bool,
    effort: Option<Effort>,
    /// The thread's extra switch when it started.
    extra: bool,
    picked: Option<String>,
    folders: Vec<String>,
    /// The check of plugins' tools; none in Bypass.
    asks: Option<Asks>,
    /// `project_trust::Look::open` that it started with.
    open: Option<String>,
    /// 0 until the server says where it listens.
    port: AtomicU16,
    /// See `Endpoint::auth`.
    auth: String,
    dir: String,
    tree: crate::job::Tree,
    kill: Mutex<Option<oneshot::Sender<()>>>,
    stderr: Arc<Mutex<String>>,
    state: Mutex<St>,
}

impl Session {
    fn state(&self) -> std::sync::MutexGuard<'_, St> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn kill(&self) {
        if let Some(tx) = lock(&self.kill).take() {
            let _ = tx.send(());
        }
    }

    fn ep(&self) -> Endpoint {
        Endpoint {
            port: self.port.load(Ordering::Relaxed),
            auth: self.auth.clone(),
        }
    }

    fn sid(&self) -> String {
        self.state().session_id.clone().unwrap_or_default()
    }

    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
        let dir = crate::http::encode(&self.dir);
        self.ep()
            .request(method, path, body, &[("x-opencode-directory", &dir)])
            .await
    }
}

#[derive(Default)]
struct ThreadState {
    session: Option<Arc<Session>>,
    starting: bool,
    interrupt_requested: bool,
    /// Held while a session starts, so a turn and a model list cannot start two.
    start: Arc<tokio::sync::Mutex<()>>,
    /// Outlives the server; see [`Allowed`].
    allowed: Vec<Allowed>,
}

struct Inner {
    store: Arc<Mutex<Store>>,
    bin: OsString,
    threads: Mutex<HashMap<ThreadId, ThreadState>>,
    approvals: Mutex<HashMap<ApprovalId, ThreadId>>,
    next_generation: AtomicU64,
}

#[derive(Clone)]
pub struct OpenCodeHttp(Arc<Inner>);

/// `provider/model` (Bunshn's id, as `opencode acp` reports it) to OpenCode's model reference.
fn model_ref(id: &str, variant: Option<&str>) -> Option<Value> {
    let (provider, model) = crate::models::plain(id).split_once('/')?;
    let mut v = json!({"providerID": provider, "id": model});
    if let Some(var) = variant {
        v["variant"] = json!(var);
    }
    Some(v)
}

/// The variant to run: the extra mode's if it is on and there is one, else the nearest to `e`.
fn pick_variant(offered: &[String], e: Option<Effort>, extra: bool) -> Option<String> {
    let offered: Vec<&str> = offered.iter().map(String::as_str).collect();
    if extra && offered.contains(&PERSISTENT) {
        return Some(PERSISTENT.to_owned());
    }
    crate::models::pick_word(&offered, e?)
}

use crate::models::PERSISTENT;

/// The agent of a thread with limits (`Thread.tools`). One of the user's own could have wider
/// permissions, which OpenCode puts above those of the config.
const LIMITED: &str = "bunshn-limited";

/// What `LIMITED` may do; the last rule that fits counts.
fn limited(tools: &[String], mode: PermissionMode, bunshn: &str) -> Value {
    let may = |tool| permits(Some(tools), tool);
    let mut p = json!({"*": "deny"});
    for tool in ["read", "grep", "glob", "list", "question", "todowrite"] {
        p[tool] = json!("allow");
    }
    // As OpenCode has it for its own agents.
    p["read"] = json!({"*": "allow", "*.env": "ask", "*.env.*": "ask", "*.env.example": "allow"});
    let bypass = mode == PermissionMode::BypassPermissions;
    if may("edit") && mode != PermissionMode::Plan {
        let asks = mode == PermissionMode::Default;
        p["edit"] = json!(if asks { "ask" } else { "allow" });
    }
    if may("shell") {
        p["bash"] = json!(if bypass { "allow" } else { "ask" });
    }
    if may("web") {
        for tool in ["webfetch", "websearch"] {
            p[tool] = json!(if bypass { "allow" } else { "ask" });
        }
    }
    p["bunshn_*"] = json!(bunshn);
    json!({"mode": "primary", "permission": p})
}

/// A new password for a server of its own, and the `Authorization` header that goes with it.
fn password() -> (String, String) {
    let password = uuid::Uuid::new_v4().simple().to_string();
    let header = base64(format!("opencode:{password}").as_bytes());
    (password, format!("Basic {header}"))
}

/// A started `opencode serve`. Dropping it ends its process tree.
struct Served {
    child: tokio::process::Child,
    tree: crate::job::Tree,
    /// Where it listens, once it says so.
    port: oneshot::Receiver<u16>,
    stderr: Arc<Mutex<String>>,
    stderr_done: tokio::task::JoinHandle<()>,
}

/// Start `opencode serve` on a free port of 127.0.0.1 in `cwd`, with what `set` adds.
#[allow(clippy::disallowed_methods)]
fn serve(
    bin: &OsString,
    cwd: &Path,
    password: &str,
    set: impl FnOnce(&mut Command),
) -> std::io::Result<Served> {
    let mut cmd = Command::new(bin);
    cmd.args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        .current_dir(cwd)
        .env("OPENCODE_SERVER_PASSWORD", password)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    crate::job::skip_current_dir(&mut cmd);
    set(&mut cmd);
    crate::job::prepare_agent(&mut cmd);
    let mut child = cmd.spawn()?;
    let stdout = child.stdout.take().expect("piped");
    let stderr = child.stderr.take().expect("piped");
    let tail = Arc::new(Mutex::new(String::new()));
    let stderr_done = crate::acp::keep_stderr_tail(stderr, tail.clone());
    // Ready once stdout says it listens; the rest of stdout is drained.
    let (ready, port) = oneshot::channel();
    let said = tail.clone();
    tokio::spawn(async move {
        let mut out = BufReader::new(stdout);
        let mut lines = Lines::new(&mut out);
        let mut ready = Some(ready);
        loop {
            let l = match lines.next_line().await {
                Ok(Some(l)) => l,
                Ok(None) => break,
                Err(e) => {
                    *said.lock().unwrap_or_else(|p| p.into_inner()) = e.to_string();
                    drop(ready.take());
                    // Thrown away: the server must not block on a full pipe.
                    let _ = tokio::io::copy(&mut out, &mut tokio::io::sink()).await;
                    break;
                }
            };
            if ready.is_some()
                && let Some(port) = crate::http::listening_port(&l)
                && let Some(tx) = ready.take()
            {
                let _ = tx.send(port);
            }
        }
    });
    let tree = crate::job::contain_agent(&child);
    Ok(Served {
        child,
        tree,
        port,
        stderr: tail,
        stderr_done,
    })
}

/// A file that is removed with this.
struct Removed(PathBuf);

impl Drop for Removed {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// The inline config merged over the user's own: the permission policy for the thread's mode,
/// Bunshn's MCP server, and the check of plugins' tools.
fn config(ctx: &ThreadCtx, mcp: Option<&crate::mcp::Spec>, asks: Option<&Asks>) -> Value {
    let (edit, bash) = match ctx.thread.permission_mode {
        PermissionMode::Default | PermissionMode::Plan => ("ask", "ask"),
        // In Auto the adapter answers for commands that only read.
        PermissionMode::AcceptEdits | PermissionMode::Auto => ("allow", "ask"),
        PermissionMode::BypassPermissions => ("allow", "allow"),
    };
    let bunshn = if ctx.thread.permission_mode == PermissionMode::BypassPermissions {
        "allow"
    } else {
        "ask"
    };
    let folders = crate::opencode::folder_rules(ctx);
    let mut c = json!({"permission": {"edit": edit, "bash": bash, "bunshn_*": bunshn,
        "external_directory": folders, "opencode_api": "deny"},
        "plugins": crate::opencode::REMOVED_PLUGINS});
    if let Some(asks) = asks {
        c["permission"][ASK] = json!("ask");
        // Last: no plugin after it changes a call that it has asked about.
        if let (Some(own), Some(plugins)) = (&asks.own, c["plugins"].as_array_mut()) {
            plugins.push(json!({"package": asks.dir, "options": {"own": own}}));
        }
    }
    if let Some(tools) = ctx.thread.tools.as_deref() {
        let mut agent = limited(tools, ctx.thread.permission_mode, bunshn);
        agent["permission"]["external_directory"] = folders;
        c["agent"] = json!({LIMITED: agent});
    }
    if let Some(m) = mcp {
        let mut command = vec![m.command.clone()];
        command.extend(m.args.iter().cloned());
        c["mcp"] = json!({crate::mcp::NAME: {
            "type": "local",
            "command": command,
            "environment": {"BUNSHN_MCP_TOKEN": m.token},
        }});
        for own in &m.shared {
            // OpenCode then does not start its own copy. Without a command it ignores this.
            c["mcp"][own] = json!({"type": "local", "command": ["bunshn"], "enabled": false});
        }
    }
    c
}

/// `GET /api/mcp`: `{data: [{name, status: {status, error?}}]}`.
fn parse_tool_servers(v: &Value) -> Vec<ToolServer> {
    let list = v["data"].as_array().into_iter().flatten();
    list.map(|s| ToolServer {
        name: s["name"].as_str().unwrap_or_default().to_owned(),
        state: tool_state(s["status"]["status"].as_str().unwrap_or_default()),
        tools: None,
        error: s["status"]["error"].as_str().map(str::to_owned),
    })
    .collect()
}

/// The subagent that the user picked for the thread, if it is one.
fn subagent(s: &Session, st: &St) -> Option<String> {
    let picked = |a: &&AgentInfo| !s.limited && a.subagent && Some(&a.id) == s.picked.as_ref();
    st.agents.iter().find(picked).map(|a| a.id.clone())
}

/// Where and what to post for a prompt: `/name rest` naming a known command runs it, and
/// `@subagent` and `$skill` mentions go along as attachments, as the TUI sends them.
async fn prompt_body(s: &Session, ctx: &ThreadCtx, sid: &str, text: String) -> (String, Value) {
    let images = crate::attachments::images(&ctx.attachments, &ctx.asked);
    let (path, mut body) = text_body(s, sid, text, &ctx.asked).await;
    if !images.is_empty() && path.ends_with("/prompt") {
        let file = |i: &crate::attachments::Image| {
            let data = crate::http::base64(&i.bytes);
            json!({"uri": format!("data:{};base64,{data}", i.mime), "name": i.name})
        };
        body["files"] = json!(images.iter().map(file).collect::<Vec<_>>());
    }
    (path, body)
}

/// [`prompt_body`] without the images.
async fn text_body(s: &Session, sid: &str, text: String, asked: &str) -> (String, Value) {
    let list = async |path: &str, key: &str| -> Vec<String> {
        let v = s.call("GET", path, None).await.unwrap_or_default();
        v["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x[key].as_str().map(str::to_owned))
            .collect()
    };
    let mut path = format!("/api/session/{sid}/prompt");
    if s.limited {
        // A command or a subagent has permissions of its own.
        return (path, json!({"text": text}));
    }
    let mut body = json!({});
    let mut text = text;
    if let Some(rest) = text.strip_prefix('/') {
        let name = rest
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned();
        if !name.is_empty() && list("/api/command", "name").await.contains(&name) {
            path = format!("/api/session/{sid}/command");
            body["name"] = json!(name);
            text = rest[name.len()..].trim_start().to_owned();
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let attach = |sigil: char, known: &[String], key: &str| -> Vec<Value> {
        crate::commands::mentions(&text, sigil)
            .into_iter()
            .filter(|(_, _, n)| known.contains(n))
            .map(|(start, end, n)| {
                let t: String = chars[start..end].iter().collect();
                json!({key: n, "mention": {"start": start, "end": end, "text": t}})
            })
            .collect()
    };
    let subs: Vec<String> = s
        .state()
        .agents
        .iter()
        .filter(|a| a.subagent)
        .map(|a| a.id.clone())
        .collect();
    let agents = attach('@', &subs, "name");
    if !agents.is_empty() {
        body["agents"] = json!(agents);
    }
    // Only what the prompt itself names: not what Bunshn puts before it.
    let named = crate::skills::mentioned(asked);
    if !named.is_empty() {
        let known = tokio::time::timeout(crate::DOLLAR_WAIT, list("/api/skill", "id")).await;
        let known = known.unwrap_or_default();
        let skills = skill_parts(&text, asked, named, &known);
        if !skills.is_empty() {
            body["skills"] = json!(skills);
        }
    }
    body["text"] = json!(text);
    (path, body)
}

/// The attachments for the skills that the prompt `asked` names, with their places in `text`,
/// which is it with something before it, or the end of it (`/command rest`).
fn skill_parts(
    text: &str,
    asked: &str,
    named: Vec<(usize, usize, String)>,
    known: &[String],
) -> Vec<Value> {
    let chars = |s: &str| s.chars().count() as isize;
    let after = text.rfind(asked).map(|at| chars(&text[..at]));
    let Some(shift) = after.or_else(|| asked.strip_suffix(text).map(|cut| -chars(cut))) else {
        return Vec::new();
    };
    let at = |i: usize| usize::try_from(i as isize + shift).ok();
    named
        .into_iter()
        .filter(|(_, _, name)| known.contains(name))
        .filter_map(|(start, end, name)| {
            let mention = json!({"start": at(start)?, "end": at(end)?, "text": format!("${name}")});
            Some(json!({"id": name, "mention": mention}))
        })
        .collect()
}

/// `GET /api/plugin` lists every plugin and none is still loading.
pub(crate) fn plugins_settled(v: &Value) -> bool {
    v["data"].as_array().is_some_and(|l| {
        !l.is_empty()
            && l.iter().all(|p| {
                !matches!(
                    p["state"]["status"].as_str(),
                    Some("loading" | "pending" | "installing" | "starting")
                )
            })
    })
}

/// `GET /api/agent` items: visible primary agents first, then subagents.
pub(crate) fn parse_agents(v: &Value) -> Vec<AgentInfo> {
    let mut list: Vec<AgentInfo> = v["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| !a["hidden"].as_bool().unwrap_or(false))
        .filter_map(|a| {
            let id = a["id"].as_str().or(a["name"].as_str())?.to_owned();
            Some(AgentInfo {
                name: a["name"].as_str().unwrap_or(&id).to_owned(),
                description: a["description"].as_str().map(str::to_owned),
                subagent: a["mode"] == "subagent",
                id,
            })
        })
        .collect();
    list.sort_by_key(|a| a.subagent);
    list
}

/// `GET /api/model` items: enabled models as `provider/model`, with context and variants.
#[allow(clippy::type_complexity)]
fn parse_models(v: &Value) -> (Vec<ModelInfo>, HashMap<String, (Option<u64>, Vec<String>)>) {
    let mut models = Vec::new();
    let mut limits = HashMap::new();
    for m in v["data"].as_array().into_iter().flatten() {
        if m["enabled"] == false {
            continue;
        }
        let (Some(p), Some(id)) = (m["providerID"].as_str(), m["id"].as_str()) else {
            continue;
        };
        let full = format!("{p}/{id}");
        let variants = m["variants"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|x| x["id"].as_str().map(str::to_owned))
            .collect();
        limits.insert(full.clone(), (m["limit"]["context"].as_u64(), variants));
        models.push(ModelInfo {
            name: m["name"].as_str().unwrap_or(id).to_owned(),
            id: full,
        });
    }
    (models, limits)
}

impl OpenCodeHttp {
    pub fn new(store: Arc<Mutex<Store>>, bin: OsString) -> Self {
        Self(Arc::new(Inner {
            store,
            bin,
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
            eprintln!("{NAME}: failed to record events: {}", e.message);
        }
    }

    /// The server of some thread, if one runs.
    pub fn running(&self) -> Option<Endpoint> {
        let threads = lock(&self.0.threads);
        let s = threads.values().find_map(|t| t.session.as_ref())?;
        Some(s.ep())
    }

    fn thread_state<R>(&self, id: &ThreadId, f: impl FnOnce(&mut ThreadState) -> R) -> R {
        f(lock(&self.0.threads).entry(id.clone()).or_default())
    }

    /// Start `opencode serve`, subscribe to its events, and open or resume the session.
    async fn start_session(
        &self,
        ctx: &ThreadCtx,
        open: Option<String>,
    ) -> anyhow::Result<Arc<Session>> {
        let stopped = || self.thread_state(&ctx.thread.id, |t| t.interrupt_requested);
        let asks = if ctx.thread.permission_mode == PermissionMode::BypassPermissions {
            None
        } else {
            let data = lock(&self.0.store).data_dir().to_path_buf();
            let dir = opencode_asks::install(&data)
                .map_err(|e| anyhow::anyhow!("could not write Bunshn's plugin: {e}"))?;
            let dir = dir.to_string_lossy().into_owned();
            // Each time: OpenCode updates itself.
            let record = async {
                let own = self.record(&data, &dir).await;
                Ok(own
                    .map_err(|e| eprintln!("{NAME}: recording its tools: {e:#}"))
                    .ok())
            };
            let own = crate::provider::start(stopped, record).await?;
            Some(Asks { dir, own })
        };
        let (session, listens) = self.spawn_server(ctx, open, asks)?;
        let opened = async {
            if listens.await.is_err() {
                anyhow::bail!("opencode serve did not start");
            }
            self.open_session(&session, ctx).await
        };
        // A failed start ends the server: its own tasks would keep it running untracked.
        if let Err(e) = crate::provider::start(stopped, opened).await {
            session.kill();
            // It says all there is to say.
            if e.is::<NotInForce>() {
                return Err(e);
            }
            let why = format!("{e:#}\n{}", lock(&session.stderr));
            anyhow::bail!("{}", why.trim());
        }
        Ok(session)
    }

    /// What OpenCode's own tools look like, as the plugin in `dir` writes it down in a start of
    /// its own without other plugins.
    async fn record(&self, data: &Path, dir: &str) -> anyhow::Result<Value> {
        let base = std::path::absolute(data.join("opencode-asks-record"))?;
        let (work, settings) = (base.join("work"), base.join("config"));
        std::fs::create_dir_all(&work)?;
        std::fs::create_dir_all(&settings)?;
        let name = format!("own-{}.json", uuid::Uuid::new_v4().simple());
        // Removed after the process below has ended.
        let file = Removed(base.join(name));
        let options = json!({"record": file.0.to_string_lossy()});
        let config = json!({"plugins": ["-*", "opencode.*",
            {"package": dir, "options": options}]});
        let (password, auth) = password();
        let mut served = serve(&self.0.bin, &work, &password, |cmd| {
            cmd.env("OPENCODE_CONFIG_DIR", &settings)
                .envs(project_trust::OPENCODE_CLOSED)
                .envs(opencode_asks::NO_WATCH)
                .env_remove("OPENCODE_CONFIG")
                .env("OPENCODE_CONFIG_CONTENT", config.to_string());
        })?;
        let written = async {
            let port = (&mut served.port).await?;
            let ep = Endpoint { port, auth };
            let cwd = crate::http::encode(&work.to_string_lossy().replace('\\', "/"));
            let header = [("x-opencode-directory", cwd.as_str())];
            loop {
                if let Ok(v) = ep.request("GET", "/api/plugin", None, &header).await {
                    match opencode_asks::check(&v, dir) {
                        opencode_asks::Check::InForce(others) if others.is_empty() => break,
                        opencode_asks::Check::Wait => {}
                        _ => anyhow::bail!("the plugin is not in force alone"),
                    }
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            // It may come a moment later.
            loop {
                if let Ok(text) = std::fs::read(&file.0) {
                    let own: Value = serde_json::from_slice(&text)?;
                    anyhow::ensure!(
                        own.as_object().is_some_and(|o| !o.is_empty()),
                        "the record is empty"
                    );
                    return Ok(own);
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        let written = tokio::time::timeout(Duration::from_secs(15), written).await;
        served.tree.kill();
        let _ = served.child.kill().await;
        written.map_err(|_| anyhow::anyhow!("no record in 15 seconds"))?
    }

    /// Start `opencode serve`, with the project's settings only if they are `open`. The receiver
    /// hears once it listens.
    fn spawn_server(
        &self,
        ctx: &ThreadCtx,
        open: Option<String>,
        asks: Option<Asks>,
    ) -> anyhow::Result<(Arc<Session>, oneshot::Receiver<()>)> {
        let (password, auth) = password();
        let mcp = lock(&self.0.store).mcp_server(&ctx.thread);
        let mut config = config(ctx, mcp.as_ref(), asks.as_ref());
        let closed = open
            .is_none()
            .then(|| project_trust::close_opencode(&self.0.store, ctx, &mut config));
        let Served {
            mut child,
            tree,
            port,
            stderr: tail,
            stderr_done,
        } = serve(&self.0.bin, Path::new(&ctx.cwd), &password, |cmd| {
            if asks.is_some() {
                cmd.envs(opencode_asks::NO_WATCH);
            }
            if let Some(closed) = closed {
                cmd.envs(closed);
            }
            cmd.env("OPENCODE_CONFIG_CONTENT", config.to_string());
        })?;

        let (kill_tx, kill_rx) = oneshot::channel();
        let session = Arc::new(Session {
            generation: self.0.next_generation.fetch_add(1, Ordering::Relaxed),
            thread_id: ctx.thread.id.clone(),
            model: ctx.thread.model.clone(),
            limited: ctx.thread.tools.is_some(),
            effort: ctx.thread.effort,
            extra: lock(&self.0.store).extra_on(&ctx.thread.id),
            picked: ctx.thread.agent.clone(),
            folders: ctx.extra_folders(),
            asks,
            open,
            port: AtomicU16::new(0),
            auth,
            dir: ctx.cwd.replace('\\', "/"),
            tree,
            kill: Mutex::new(Some(kill_tx)),
            stderr: tail,
            state: Mutex::new(St {
                mode: ctx.thread.permission_mode,
                base: ctx.thread.permission_mode,
                ..St::default()
            }),
        });

        let (ready_tx, ready_rx) = oneshot::channel::<()>();
        let s = session.clone();
        tokio::spawn(async move {
            if let Ok(port) = port.await {
                s.port.store(port, Ordering::Relaxed);
                let _ = ready_tx.send(());
            }
        });
        let (this, s) = (self.clone(), session.clone());
        tokio::spawn(async move {
            tokio::select! {
                _ = child.wait() => s.tree.kill(),
                _ = kill_rx => { s.tree.kill(); let _ = child.kill().await; }
            }
            // Let the last of stderr arrive: it explains a crash.
            let _ = tokio::time::timeout(Duration::from_millis(500), stderr_done).await;
            this.on_exit(&s);
        });
        Ok((session, ready_rx))
    }

    /// Subscribe to events and open or resume the thread's session in a started server.
    async fn open_session(&self, session: &Arc<Session>, ctx: &ThreadCtx) -> anyhow::Result<()> {
        // Subscribe before the session exists so no event is missed.
        let (sub_tx, sub_rx) = oneshot::channel();
        let (this, s) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let ep = s.ep();
            let s2 = s.clone();
            let res = ep
                .events("/api/event", sub_tx, |ev| this.handle_event(&s2, ev))
                .await;
            if let Err(e) = res {
                eprintln!("{NAME}: event stream ended: {e:#}");
                // Above the limit: say so in the turn.
                let kind = e.downcast_ref::<std::io::Error>().map(std::io::Error::kind);
                if kind == Some(std::io::ErrorKind::InvalidData) {
                    s.state().ended = Some(format!("{e:#}"));
                }
            }
            // Without events no turn can finish: end the process (on_exit fails the turn).
            s.kill();
        });
        sub_rx
            .await
            .map_err(|_| anyhow::anyhow!("could not subscribe to opencode events"))?;

        let agents = self.fetch_agents(session).await;
        // Before the session is opened.
        if let Some(asks) = &session.asks {
            let (on, plugins) = self
                .check_asks(session, asks, Duration::from_secs(15))
                .await
                .ok_or(NotInForce)?;
            let mut st = session.state();
            (st.asks, st.plugins) = (Some(on), plugins);
            if std::mem::take(&mut st.changed) {
                let (this, s) = (self.clone(), session.clone());
                tokio::spawn(async move { this.recheck_asks(&s).await });
            }
        }
        let (models, limits) = match session.call("GET", "/api/model", None).await {
            Ok(v) => parse_models(&v),
            Err(e) => {
                eprintln!("{NAME}: listing models: {e:#}");
                Default::default()
            }
        };
        let (subagents, primaries): (Vec<_>, Vec<_>) = agents.iter().partition(|a| a.subagent);
        let primaries: Vec<AgentInfo> = primaries.into_iter().cloned().collect();
        let picked_primary = ctx
            .thread
            .agent
            .as_deref()
            .filter(|p| !subagents.iter().any(|a| a.id == *p));
        let picked_primary = if session.limited {
            Some(LIMITED)
        } else {
            picked_primary
        };

        // Resume the stored session if the server still has it.
        let mut opened = None;
        if let Some(id) = ctx.session_id.as_deref().filter(|id| id.starts_with("ses")) {
            match session
                .call("GET", &format!("/api/session/{id}"), None)
                .await
            {
                Ok(v) => opened = self.follow(session, ctx, id, v["data"].clone()).await,
                Err(e) => eprintln!("{NAME}: session {id} not resumable: {e:#}"),
            }
        }
        if ctx.session_id.is_some() && opened.is_none() {
            lock(&self.0.store).lost_session(ctx);
        }
        let current_agent = opened
            .as_ref()
            .and_then(|o| o["agent"].as_str())
            .map(str::to_owned);
        let want_agent = pick_mode(
            picked_primary,
            (ctx.thread.permission_mode == PermissionMode::Plan).then_some("plan"),
            ctx.thread.permission_mode,
            &primaries,
            current_agent.as_deref(),
        );
        let model_now = |o: &Value| {
            Some(format!(
                "{}/{}",
                o["model"]["providerID"].as_str()?,
                o["model"]["id"].as_str()?
            ))
        };
        let variant = |model: Option<&str>| {
            let offered = &limits.get(crate::models::plain(model?))?.1;
            pick_variant(offered, ctx.thread.effort, session.extra)
        };

        let opened = match opened {
            Some(o) => {
                let id = o["id"].as_str().unwrap_or_default().to_owned();
                if let Some(a) = want_agent
                    .as_deref()
                    .filter(|a| current_agent.as_deref() != Some(a))
                {
                    let body = json!({"agent": a});
                    if let Err(e) = session
                        .call("POST", &format!("/api/session/{id}/agent"), Some(&body))
                        .await
                    {
                        if session.limited {
                            anyhow::bail!("could not limit its tools: {e:#}");
                        }
                        eprintln!("{NAME}: could not switch agent to {a}: {e:#}");
                    }
                }
                let model = ctx.thread.model.clone().or_else(|| model_now(&o));
                let var = variant(model.as_deref());
                // It would go on in the extra mode that was turned off.
                let stays = o["model"]["variant"] == PERSISTENT && var.is_none();
                if (ctx.thread.model.is_some() || var.is_some() || stays)
                    && let Some(r) = model.as_deref().and_then(|m| model_ref(m, var.as_deref()))
                {
                    let body = json!({"model": r});
                    session
                        .call("POST", &format!("/api/session/{id}/model"), Some(&body))
                        .await
                        .map_err(|e| anyhow::anyhow!("model: {e:#}"))?;
                }
                json!({"id": id, "agent": want_agent.or(current_agent), "model": model})
            }
            None => {
                let mut body = json!({
                    "title": ctx.thread.title,
                    "location": {"directory": session.dir},
                });
                if let Some(a) = &want_agent {
                    body["agent"] = json!(a);
                }
                if let Some(r) = ctx
                    .thread
                    .model
                    .as_deref()
                    .and_then(|m| model_ref(m, variant(Some(m)).as_deref()))
                {
                    body["model"] = r;
                }
                let v = session
                    .call("POST", "/api/session", Some(&body))
                    .await
                    .map_err(|e| anyhow::anyhow!("create session: {e:#}"))?;
                let d = &v["data"];
                if session.limited && d["agent"] != LIMITED {
                    anyhow::bail!("could not limit its tools: it runs {}", d["agent"]);
                }
                let model = model_now(d);
                // No model picked: the effort applies to the default model now known.
                if ctx.thread.model.is_none()
                    && let Some(var) = variant(model.as_deref())
                    && let Some(r) = model.as_deref().and_then(|m| model_ref(m, Some(&var)))
                    && let Some(id) = d["id"].as_str()
                {
                    let body = json!({"model": r});
                    if let Err(e) = session
                        .call("POST", &format!("/api/session/{id}/model"), Some(&body))
                        .await
                    {
                        eprintln!("{NAME}: could not set variant {var}: {e:#}");
                    }
                }
                json!({"id": d["id"], "agent": d["agent"], "model": model})
            }
        };
        let session_id = opened["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| anyhow::anyhow!("opencode returned no session id"))?
            .to_owned();
        // Before any prompt: without them it does not start.
        self.rule(session, ctx, &session_id, opened["agent"].as_str())
            .await
            .map_err(|e| anyhow::anyhow!("could not set what it may do: {e:#}"))?;
        {
            let mut st = session.state();
            st.session_id = Some(session_id.clone());
            st.agents = agents;
            st.agent = ctx
                .thread
                .agent
                .clone()
                .filter(|_| !session.limited)
                .or_else(|| opened["agent"].as_str().map(str::to_owned))
                // OpenCode's own clients take the first primary agent as the default.
                .or_else(|| primaries.first().map(|a| a.id.clone()));
            st.models = models;
            st.model = opened["model"].as_str().map(str::to_owned);
            st.limits = limits;
        }
        if let Err(e) = lock(&self.0.store).set_session_id(&ctx.thread.id, &session_id, &ctx.cwd) {
            eprintln!("{NAME}: failed to store session id: {e}");
        }
        Ok(())
    }

    /// The names of the plugins beside the check in `dir`, once the list shows it in force;
    /// `None` if it does not within `wait`.
    async fn asks_in_force(&self, s: &Session, dir: &str, wait: Duration) -> Option<Vec<String>> {
        let listed = async {
            loop {
                if let Ok(v) = s.call("GET", "/api/plugin", None).await {
                    match opencode_asks::check(&v, dir) {
                        opencode_asks::Check::InForce(plugins) => return Some(plugins),
                        opencode_asks::Check::Not => return None,
                        opencode_asks::Check::Wait => {}
                    }
                }
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
        };
        tokio::time::timeout(wait, listed).await.ok().flatten()
    }

    /// Whether the check is in force, with the names of the plugins beside it. `None`: it is not
    /// and there may be something to ask about, so the server is not to be used.
    async fn check_asks(
        &self,
        s: &Session,
        asks: &Asks,
        wait: Duration,
    ) -> Option<(bool, Vec<String>)> {
        let dir = &asks.dir;
        // Without a record it was not loaded, so there is nothing to wait for.
        if asks.own.is_some()
            && let Some(plugins) = self.asks_in_force(s, dir, wait).await
        {
            return Some((true, plugins));
        }
        let mut servers = Value::Null;
        // The list is empty until OpenCode has read its settings.
        for _ in 0..20 {
            servers = s.call("GET", "/api/mcp", None).await.ok()?;
            if !parse_tool_servers(&servers).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let plugins = s.call("GET", "/api/plugin", None).await.ok()?;
        opencode_asks::nothing_to_ask(&plugins, &servers, dir).then(|| (false, Vec::new()))
    }

    /// The plugins changed: look again, and end the server if it is no longer to be used.
    /// Tools can run meanwhile: a short wait for a list that does not show it yet, and none for
    /// one that shows it failed or not last.
    async fn recheck_asks(&self, s: &Arc<Session>) {
        let Some(asks) = &s.asks else { return };
        let wait = Duration::from_secs(5);
        let was_on = s.state().asks == Some(true);
        let now = if was_on {
            let plugins = self.asks_in_force(s, &asks.dir, wait).await;
            plugins.map(|p| (true, p))
        } else {
            self.check_asks(s, asks, wait).await
        };
        let mut st = s.state();
        match now {
            Some((on, plugins)) => (st.asks, st.plugins) = (Some(on), plugins),
            None => {
                st.ended = Some(NotInForce.to_string());
                drop(st);
                s.kill();
            }
        }
    }

    /// Put the thread's rules on its session and on those of its subagents, which keep what
    /// they were made with (see `opencode::session_rules`).
    async fn rule(
        &self,
        session: &Session,
        ctx: &ThreadCtx,
        id: &str,
        agent: Option<&str>,
    ) -> anyhow::Result<()> {
        let agents = session.call("GET", "/api/agent", None).await?;
        let permissions = agents["data"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|a| agent.is_none_or(|id| a["id"] == id))
            .and_then(|a| a["permissions"].as_array())
            .cloned()
            .unwrap_or_default();
        let mut rules = crate::opencode::session_rules(ctx, &permissions);
        // Last, so that it holds also where no hook of the check is there.
        if session.asks.is_some() {
            rules.push((ASK.to_owned(), "*".to_owned(), "ask"));
        }
        let rules: Vec<Value> = rules
            .into_iter()
            .map(|(action, resource, effect)| {
                json!({"action": action, "resource": resource, "effect": effect})
            })
            .collect();
        let body = json!({"permissions": rules});
        // The session, then its subagents and theirs.
        let mut ids = vec![id.to_owned()];
        let mut done = 0;
        while let Some(id) = ids.get(done).cloned() {
            done += 1;
            session
                .call("PATCH", &format!("/api/session/{id}"), Some(&body))
                .await?;
            let children = format!("/api/session?parentID={id}&limit=1000");
            let children = session.call("GET", &children, None).await?;
            let children = children["data"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|s| s["parentID"] == id.as_str())
                .filter_map(|s| s["id"].as_str());
            for child in children {
                if !ids.iter().any(|x| x == child) {
                    ids.push(child.to_owned());
                }
            }
        }
        // A subagent of an earlier turn is one of the thread's too.
        session.state().children.extend(ids.into_iter().skip(1));
        Ok(())
    }

    /// Session `id`, as the server told of it, once it is in the thread's folder. OpenCode answers
    /// from any folder, but goes on working in the session's own until told to move, so one that
    /// does not say it has moved is not used.
    async fn follow(
        &self,
        session: &Session,
        ctx: &ThreadCtx,
        id: &str,
        found: Value,
    ) -> Option<Value> {
        let there = |s: &Value| {
            let dir = s["location"]["directory"].as_str();
            dir.map(|d| crate::files::same_dir(d, &ctx.cwd))
        };
        if there(&found).unwrap_or(ctx.session_dir == ctx.cwd) {
            return Some(found);
        }
        let path = format!("/api/session/{id}");
        let to = json!({"directory": session.dir});
        let moved = async {
            session
                .call("POST", &format!("{path}/move"), Some(&to))
                .await?;
            session.call("GET", &path, None).await
        };
        match moved.await {
            Ok(v) if there(&v["data"]) == Some(true) => return Some(v["data"].clone()),
            Ok(_) => eprintln!("{NAME}: session {id} stayed in its old folder"),
            Err(e) => eprintln!("{NAME}: session {id} did not move: {e:#}"),
        }
        None
    }

    /// The server's agents. Plugins load in the background after the server listens, and
    /// plugin agents can replace the built-in ones (`build`), so this waits until the plugin
    /// list is filled and none is still loading.
    async fn fetch_agents(&self, s: &Session) -> Vec<AgentInfo> {
        for _ in 0..100 {
            match s.call("GET", "/api/plugin", None).await {
                Ok(v) if plugins_settled(&v) => break,
                Ok(_) => {}
                Err(e) => {
                    eprintln!("{NAME}: listing plugins: {e:#}");
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        for _ in 0..10 {
            match s.call("GET", "/api/agent", None).await {
                Ok(v) => {
                    let list = parse_agents(&v);
                    if !list.is_empty() {
                        return list;
                    }
                }
                Err(e) => eprintln!("{NAME}: listing agents: {e:#}"),
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        Vec::new()
    }

    async fn live(&self, ctx: &ThreadCtx) -> anyhow::Result<Arc<Session>> {
        match self.thread_state(&ctx.thread.id, |t| t.session.clone()) {
            Some(s) => Ok(s),
            None => self.ensure_session(ctx).await,
        }
    }

    pub async fn list_agents(
        &self,
        ctx: &ThreadCtx,
    ) -> anyhow::Result<(Vec<AgentInfo>, Option<String>)> {
        let s = self.live(ctx).await?;
        let st = s.state();
        Ok((st.agents.clone(), st.agent.clone()))
    }

    /// The MCP servers of the thread's OpenCode (see `Request::ListToolServers`).
    pub async fn tool_servers(
        &self,
        ctx: &ThreadCtx,
        start: bool,
    ) -> anyhow::Result<Vec<ToolServer>> {
        let s = match self.thread_state(&ctx.thread.id, |t| t.session.clone()) {
            Some(s) => s,
            None if start => self.ensure_session(ctx).await?,
            None => return Ok(Vec::new()),
        };
        // The list is empty until OpenCode has read its settings.
        for _ in 0..20 {
            let list = parse_tool_servers(&s.call("GET", "/api/mcp", None).await?);
            if !list.is_empty() || !start {
                return Ok(list);
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(Vec::new())
    }

    pub async fn list_models(
        &self,
        ctx: &ThreadCtx,
    ) -> anyhow::Result<(Vec<ModelInfo>, Option<String>)> {
        let s = self.live(ctx).await?;
        let st = s.state();
        Ok((st.models.clone(), st.model.clone()))
    }

    /// The live session if its start-up options still match, else a new one.
    async fn ensure_session(&self, ctx: &ThreadCtx) -> anyhow::Result<Arc<Session>> {
        let start = self.thread_state(&ctx.thread.id, |t| t.start.clone());
        let _starting = start.lock().await;
        // An "Always" ends with the permission mode it was said in.
        self.thread_state(&ctx.thread.id, |t| {
            t.allowed.retain(|a| a.0 == ctx.thread.permission_mode);
        });
        let look = project_trust::look(&self.0.store, ctx).await;
        let extra = lock(&self.0.store).extra_on(&ctx.thread.id);
        if let Some(s) = self.thread_state(&ctx.thread.id, |t| t.session.clone()) {
            if s.model == ctx.thread.model
                && s.state().mode == ctx.thread.permission_mode
                // Started for Bypass: what it was told then asks nothing.
                && (s.state().base == PermissionMode::BypassPermissions)
                    == (ctx.thread.permission_mode == PermissionMode::BypassPermissions)
                && s.effort == ctx.thread.effort
                && s.extra == extra
                && s.picked == ctx.thread.agent
                && s.folders == ctx.extra_folders()
                && s.dir == ctx.cwd.replace('\\', "/")
                && s.open == look.open
            {
                return Ok(s);
            }
            s.kill();
            self.thread_state(&ctx.thread.id, |t| t.session = None);
        }
        let mut open = look.open;
        loop {
            let s = self.start_session(ctx, open.clone()).await?;
            self.thread_state(&ctx.thread.id, |t| t.session = Some(s.clone()));
            // From here on `end_open` finds it. What changed before that shows now.
            let now = project_trust::look(&self.0.store, ctx).await.open;
            if now == open {
                return Ok(s);
            }
            open = now;
            s.kill();
            self.thread_state(&ctx.thread.id, |t| t.session = None);
        }
    }

    /// End every server of `project` that has its settings, also at work: the user took their yes
    /// back. The next turn resumes the conversation without them.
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
            s.kill();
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
        // Until the agent has the prompt, the note about a rewind waits for one that reaches it.
        let keep_note = || {
            if let Some(note) = &ctx.rewind_note {
                lock(&self.0.store).keep_rewind_note(&thread_id, Some(note));
            }
        };
        if interrupted {
            keep_note();
            return fail_turn(&self.0.store, &thread_id, turn_id, "interrupted".to_owned());
        }
        let s = match started {
            Ok(s) => s,
            Err(e) => {
                keep_note();
                let why = if e.is::<NotInForce>() {
                    e.to_string()
                } else {
                    format!("failed to start {NAME}: {e:#}")
                };
                fail_turn(&self.0.store, &thread_id, turn_id, why);
                return;
            }
        };
        let (sid, subagent) = {
            let mut st = s.state();
            st.turn = Some(turn_id.clone());
            st.stepped = false;
            st.steers.clear();
            st.over = None;
            st.compacting = is_compact(&text);
            st.error = None;
            (st.limit, st.waits) = (false, false);
            st.goal = ctx.goal.as_ref().map(|g| Rounds::new(g.text.clone()));
            (st.session_id.clone().unwrap_or_default(), subagent(&s, &st))
        };
        // A picked subagent gets each prompt through an agent mention, as `@name` does in the
        // TUI; the primary agent hands the work to it.
        let compact = is_compact(&text);
        let text = match subagent {
            Some(sub) => format!("@{sub} {text}"),
            None => text,
        };
        let (path, body) = if compact {
            (format!("/api/session/{sid}/compact"), json!({}))
        } else {
            prompt_body(&s, &ctx, &sid, text).await
        };
        // Stopped before the agent had the prompt: it does not get it.
        {
            let st = s.state();
            if st.interrupting {
                keep_note();
                return self.finish_locked(&s, st, "interrupted", None, false);
            }
            if let Some(why) = st.ended.clone() {
                keep_note();
                return self.finish_locked(&s, st, "failed", Some(why), false);
            }
        }
        lock(&self.0.store).clocks.handed(&thread_id);
        let sent = s.call("POST", &path, Some(&body)).await;
        let again = {
            let st = s.state();
            // Stop, or the server's end, may have ended the turn meanwhile.
            if st.turn.as_ref() != Some(&turn_id) {
                return;
            }
            if let Err(e) = sent {
                keep_note();
                return self.finish_locked(&s, st, "failed", Some(format!("{e:#}")), false);
            }
            st.interrupting
        };
        // The interrupt may have come before the prompt, with nothing to stop.
        if again {
            let path = format!("/api/session/{sid}/interrupt");
            if let Err(e) = s.call("POST", &path, None).await {
                eprintln!("{NAME}: interrupt: {e:#}");
            }
        }
    }

    /// Close the cards of the pending approvals, but those of the sessions that `keep` names.
    fn close_pending(
        &self,
        st: &mut St,
        thread_id: &ThreadId,
        keep: impl Fn(&str) -> bool,
    ) -> Vec<Event> {
        let mut approvals = lock(&self.0.approvals);
        let gone = st.pending.extract_if(|_, (sid, ..)| !keep(sid));
        gone.map(|(id, _)| {
            approvals.remove(&id);
            denied(thread_id, id)
        })
        .collect()
    }

    /// The thread's status once one of its questions is gone. A turn that ended can still be on
    /// its way into the store.
    fn still(&self, st: &St, thread_id: &ThreadId) -> ThreadStatus {
        if !st.pending.is_empty() {
            ThreadStatus::NeedsYou
        } else if st.turn.is_some() || lock(&self.0.store).open_turn(thread_id).is_some() {
            ThreadStatus::Working
        } else {
            ThreadStatus::Idle
        }
    }

    /// A round of the goal ended well: judge it. False when no goal is worked on, or the turn is
    /// to end anyway.
    fn check_round(&self, s: &Arc<Session>) -> bool {
        let mut st = s.state();
        let events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        let (usd, turn, model) = (st.cost, st.turn.clone(), st.model.clone());
        let on = !st.interrupting;
        let Some(g) = st.goal.as_mut().filter(|g| on && !g.checking) else {
            drop(st);
            self.emit(&s.thread_id, None, events);
            return false;
        };
        g.checking = true;
        let (goal, reply) = (g.goal.clone(), std::mem::take(&mut g.reply));
        let tools = g.tools;
        drop(st);
        self.emit(&s.thread_id, None, events);
        lock(&self.0.store).goal_progress(&s.thread_id, 0, tools);
        let (this, s) = (self.clone(), s.clone());
        tokio::spawn(async move {
            let stopped = || {
                let st = s.state();
                st.turn != turn || st.interrupting
            };
            let judge = Judge {
                provider: Provider::OpenCode,
                bin: &this.0.bin,
                model,
            };
            let on = (goal.as_str(), reply.as_str());
            let after =
                goalcheck::after_round(&this.0.store, judge, &s.thread_id, on, usd, stopped).await;
            let next = {
                let mut st = s.state();
                if st.turn != turn {
                    return;
                }
                st.cost += after.spent.usd;
                st.input_tokens += after.spent.input;
                st.output_tokens += after.spent.output;
                match after.next {
                    _ if st.interrupting => Err(("interrupted", None)),
                    Some(reason) => {
                        st.goal.as_mut().expect("set above").next();
                        (st.stepped, st.denied, st.error) = (false, false, None);
                        Ok((reason, subagent(&s, &st)))
                    }
                    None => {
                        // Over: for `finish_turn` it is a turn like any other.
                        st.goal = None;
                        let failed = after.error.is_some();
                        Err((if failed { "failed" } else { "succeeded" }, after.error))
                    }
                }
            };
            let (reason, sub) = match next {
                Ok(next) => next,
                Err((outcome, why)) => return this.finish_turn(&s, outcome, why),
            };
            let heard = lock(&this.0.store).goal_heard(&s.thread_id);
            let text = goalcheck::next_prompt(&goal, &reason, &heard);
            let text = match sub {
                Some(sub) => format!("@{sub} {text}"),
                None => text,
            };
            let sid = s.sid();
            let asked = text.clone();
            let (path, body) = text_body(&s, &sid, text, &asked).await;
            if let Err(e) = s.call("POST", &path, Some(&body)).await {
                this.finish_turn(&s, "failed", Some(format!("{e:#}")));
            }
        });
        true
    }

    /// End the turn on the root session's execution end (`outcome`: succeeded, interrupted,
    /// failed).
    fn finish_turn(&self, s: &Arc<Session>, outcome: &str, reason: Option<String>) {
        if outcome == "succeeded" && self.check_round(s) {
            return;
        }
        let st = s.state();
        self.finish_locked(s, st, outcome, reason, true);
    }

    /// End the open turn, if any. Without `spent`, the turn reports no usage.
    fn finish_locked(
        &self,
        s: &Session,
        mut st: std::sync::MutexGuard<'_, St>,
        outcome: &str,
        reason: Option<String>,
        spent: bool,
    ) {
        let Some(turn_id) = st.turn.take() else {
            return;
        };
        let interrupted = std::mem::take(&mut st.interrupting);
        let denied = std::mem::take(&mut st.denied);
        // A no ends OpenCode's run. The goal waits for what the user has to say.
        if st.goal.take().is_some() && denied {
            lock(&self.0.store).goal_ends(&s.thread_id, GoalStatus::Paused);
        }
        let mut events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        // A subagent can go on in the background after the turn, also one that ends at a no to
        // the session: what it asks stays open. Not after Stop, which says no to it as well.
        let stays = !st.exited && !interrupted;
        let root = st.session_id.clone().unwrap_or_default();
        if interrupted && !st.exited {
            for (sid, req, _) in st.pending.values().filter(|(sid, ..)| *sid != root) {
                reply(s, sid, req, json!({"decision": "reject"}));
            }
        }
        events.extend(self.close_pending(&mut st, &s.thread_id, |sid| stays && sid != root));
        let status = match st.pending.is_empty() {
            true => ThreadStatus::Idle,
            false => ThreadStatus::NeedsYou,
        };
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
        let (ok, error) = match outcome {
            "succeeded" => (true, None),
            _ if interrupted => (false, Some("interrupted".to_owned())),
            // A rejected permission ends the run; that is the user's answer, not a failure.
            "interrupted" if denied => (true, None),
            other => (
                false,
                Some(
                    st.error
                        .take()
                        .or(reason)
                        .unwrap_or_else(|| other.to_owned()),
                ),
            ),
        };
        let window = st
            .model
            .as_ref()
            .and_then(|m| st.limits.get(m))
            .and_then(|l| l.0);
        let usage = Usage {
            input_tokens: std::mem::take(&mut st.input_tokens),
            output_tokens: std::mem::take(&mut st.output_tokens),
            cost_usd: std::mem::take(&mut st.cost),
            context_used: st.context,
            context_window: st.context.and(window),
        };
        events.push(Event::TurnCompleted {
            thread_id: s.thread_id.clone(),
            turn_id,
            ok,
            error,
            usage: spent.then_some(usage),
        });
        // Which limit, and when it resets, its account says.
        if std::mem::take(&mut st.limit) && !ok && !interrupted {
            events.push(crate::resume::stopped(
                &s.thread_id,
                String::new(),
                None,
                false,
            ));
        }
        drop(st);
        self.emit(&s.thread_id, Some(status), events);
    }

    fn on_exit(&self, s: &Arc<Session>) {
        // False: Bunshn ended it, and has let it go already.
        let by_itself = self.thread_state(&s.thread_id, |t| {
            let own = t
                .session
                .as_ref()
                .is_some_and(|c| c.generation == s.generation);
            if own {
                t.session = None;
            }
            own
        });
        let mut st = s.state();
        st.exited = true;
        if st.turn.is_some() {
            let tail = lock(&s.stderr).trim().to_owned();
            let why = match &st.ended {
                Some(why) => why.clone(),
                None if tail.is_empty() => format!("{NAME} exited"),
                None => format!("{NAME} exited: {tail}"),
            };
            // Not what a step failed with before the server ended.
            st.error = None;
            return self.finish_locked(s, st, "failed", Some(why), false);
        }
        let mut events: Vec<Event> = flush_msg(&mut st, &s.thread_id).into_iter().collect();
        let gone = self.close_pending(&mut st, &s.thread_id, |_| false);
        let asked = gone.last().cloned();
        events.extend(gone);
        let status = self.still(&st, &s.thread_id);
        drop(st);
        if !events.is_empty() {
            self.emit(&s.thread_id, Some(status), events);
        }
        if let Some(gone) = asked.filter(|_| by_itself) {
            self.send_held(&s.thread_id, status, gone);
        }
    }

    /// The last card of a thread went without an answer while no turn ran: no turn will end to
    /// send what was queued meanwhile.
    fn send_held(&self, thread_id: &ThreadId, status: ThreadStatus, gone: Event) {
        let store = lock(&self.0.store);
        if status == ThreadStatus::Idle && !store.asks(thread_id) {
            store.end_again(gone);
        }
    }

    fn handle_event(&self, s: &Arc<Session>, ev: Value) {
        let d = &ev["data"];
        let ty = ev["type"].as_str().unwrap_or_default();
        let thread_id = &s.thread_id;
        let mut st = s.state();
        if let Some(id) = ev["id"].as_str() {
            if st.seen.iter().any(|x| x == id) {
                return;
            }
            if st.seen.len() >= SEEN_MAX {
                st.seen.pop_front();
            }
            st.seen.push_back(id.to_owned());
        }
        // It is of no session.
        if ty == "plugin.updated" {
            if st.asks.is_some() {
                let (this, s) = (self.clone(), s.clone());
                tokio::spawn(async move { this.recheck_asks(&s).await });
            } else {
                st.changed = true;
            }
            return;
        }
        let Some(root) = st.session_id.clone() else {
            return;
        };
        let sid = d["sessionID"].as_str().unwrap_or_default();
        if ty == "session.created"
            && let Some(parent) = d["parentID"].as_str()
            && (parent == root || st.children.contains(parent))
        {
            st.children.insert(sid.to_owned());
            return;
        }
        let is_root = sid == root;
        if ty == "permission.replied" {
            return self.settled(s, st, d);
        }
        let child = st.children.contains(sid);
        if child && let Some(call) = d["id"].as_str() {
            match ty {
                "session.tool.called" if st.below.len() < BELOW_MAX => {
                    st.below
                        .insert((sid.to_owned(), call.to_owned()), d["input"].clone());
                }
                "session.tool.success" | "session.tool.failed" => {
                    st.below.remove(&(sid.to_owned(), call.to_owned()));
                }
                _ => {}
            }
        }
        // A question of the check must not stay open: not from a session that nobody knows. And
        // a subagent may ask anything after the turn has ended.
        if ty == "permission.asked" {
            let check = d["action"] == ASK;
            if check && !is_root && !child {
                drop(st);
                if let Some(req) = d["id"].as_str() {
                    let why = "Bunshn does not know this session, so it said no.";
                    reply(s, sid, req, json!({"decision": "reject", "message": why}));
                }
                return;
            }
            if st.turn.is_none() && (check || child) {
                drop(st);
                let shared = lock(&self.0.store).shared_servers();
                st = s.state();
                let (events, ask) = self.permission(&mut st, s, d, &shared);
                drop(st);
                let status = ask.then_some(ThreadStatus::NeedsYou);
                return self.emit(thread_id, status, events);
            }
        }
        // Only a running turn's events are shown (a resumed session may still be finishing).
        if !is_root && !st.children.contains(sid) || st.turn.is_none() {
            drop(st);
            // What it does there is not in the log, so it can be the web.
            if ty == "session.tool.called" {
                lock(&self.0.store).web_below(thread_id);
            }
            return;
        }
        let mut events = Vec::new();
        let mut status = None;
        // What a step of the goal's round used, and whether it was the last.
        let mut used = None;
        // A subagent's steps and questions show in the thread, but are not its model's answer.
        let signs = matches!(
            ty,
            "session.step.started"
                | "session.tool.input.started"
                | "session.tool.called"
                | "permission.asked"
        );
        if is_root && signs {
            let store = lock(&self.0.store);
            match ty {
                "session.step.started" => store.clocks.again(thread_id),
                _ => store.clocks.answers(thread_id),
            }
        }
        match ty {
            "session.text.delta" if is_root => {
                let delta = d["delta"].as_str().unwrap_or_default();
                let id = format!(
                    "{}:{}",
                    d["assistantMessageID"].as_str().unwrap_or_default(),
                    d["ordinal"].as_u64().unwrap_or(0)
                );
                if st.msg.as_ref().is_some_and(|(cur, _)| *cur != id) {
                    events.extend(flush_msg(&mut st, thread_id));
                }
                if !delta.is_empty() {
                    st.msg
                        .get_or_insert_with(|| (id.clone(), String::new()))
                        .1
                        .push_str(delta);
                    drop(st);
                    lock(&self.0.store).ephemeral(EphemeralEvent::TextDelta {
                        thread_id: thread_id.clone(),
                        message_id: id,
                        text: delta.to_owned(),
                    });
                    st = s.state();
                }
            }
            // shortcut: fields assumed to mirror `session.text.delta`; not yet seen live.
            "session.reasoning.delta" if is_root => {
                let delta = d["delta"].as_str().unwrap_or_default();
                if !delta.is_empty() {
                    drop(st);
                    lock(&self.0.store).ephemeral(EphemeralEvent::ReasoningDelta {
                        thread_id: thread_id.clone(),
                        message_id: d["assistantMessageID"]
                            .as_str()
                            .unwrap_or_default()
                            .to_owned(),
                        text: delta.to_owned(),
                    });
                    st = s.state();
                }
            }
            "session.text.ended" if is_root => {
                if let Some((_, text)) = st.msg.as_mut()
                    && let Some(full) = d["text"].as_str()
                {
                    *text = full.to_owned();
                }
                events.extend(flush_msg(&mut st, thread_id));
            }
            "session.tool.input.started" => {
                events.extend(flush_msg(&mut st, thread_id));
                if let Some(id) = d["id"].as_str() {
                    st.tools.entry(id.to_owned()).or_insert(Tool {
                        name: d["name"].as_str().unwrap_or("tool").to_owned(),
                        input: Value::Null,
                        started: false,
                        finished: false,
                    });
                }
            }
            "session.tool.called" => {
                events.extend(flush_msg(&mut st, thread_id));
                if let Some(id) = d["id"].as_str() {
                    let t = st.tools.entry(id.to_owned()).or_insert(Tool {
                        name: d["name"].as_str().unwrap_or("tool").to_owned(),
                        input: Value::Null,
                        started: false,
                        finished: false,
                    });
                    t.input = d["input"].clone();
                    events.extend(start_tool(&mut st, thread_id, id));
                    if let Some(g) = &mut st.goal {
                        g.tools = true;
                    }
                }
            }
            "session.tool.success" | "session.tool.failed" => {
                if let Some(id) = d["id"].as_str() {
                    events.extend(start_tool(&mut st, thread_id, id));
                    if let Some(t) = st.tools.get_mut(id)
                        && !t.finished
                    {
                        t.finished = true;
                        let out = if ty == "session.tool.success" {
                            content_text(&d["content"])
                        } else {
                            d["error"]["message"]
                                .as_str()
                                .or(d["error"].as_str())
                                .unwrap_or_default()
                                .to_owned()
                        };
                        events.push(Event::ToolCallFinished {
                            thread_id: thread_id.clone(),
                            call_id: id.to_owned(),
                            ok: ty == "session.tool.success",
                            output_excerpt: out,
                        });
                    }
                }
            }
            "session.step.ended" => {
                let t = &d["tokens"];
                let n = |v: &Value| v.as_u64().unwrap_or(0);
                if st.goal.is_some() {
                    // Its subagents spend the goal's money too.
                    let cost = d["cost"].as_f64().unwrap_or(0.0);
                    st.cost += if is_root { 0.0 } else { cost };
                    let last = is_root && d["finish"] == "stop";
                    let new = n(&t["input"]) + n(&t["cache"]["write"]) + n(&t["output"]);
                    let usd = st.cost + if is_root { cost } else { 0.0 };
                    used = Some((new, usd, last));
                }
                if !is_root {
                    drop(st);
                    self.emit(thread_id, None, events);
                    return self.spent(s, used);
                }
                let input = n(&t["input"]) + n(&t["cache"]["read"]) + n(&t["cache"]["write"]);
                st.input_tokens += input;
                st.output_tokens += n(&t["output"]);
                st.cost += d["cost"].as_f64().unwrap_or(0.0);
                st.context = Some(input + n(&t["output"]));
            }
            "session.inbox.delivered" if is_root => {
                st.over = None;
                st.steers.retain(|id| d["inboxID"] != **id);
            }
            "session.step.started" if is_root => {
                st.stepped = true;
                st.over = None;
                st.limit = false;
                if std::mem::take(&mut st.waits) {
                    events.push(Event::LimitStopChanged {
                        thread_id: thread_id.clone(),
                        stop: None,
                    });
                }
                if let (Some(p), Some(m)) =
                    (d["model"]["providerID"].as_str(), d["model"]["id"].as_str())
                {
                    st.model = Some(format!("{p}/{m}"));
                }
                // Its plan agent and the one that builds can take turns by themselves. A picked
                // agent is no permission mode.
                if let Some(agent) = d["agent"].as_str()
                    && s.picked.is_none()
                    && !s.limited
                {
                    let was = st.agent.replace(agent.to_owned());
                    let is = agent == "plan";
                    if (is || was.as_deref() == Some("plan"))
                        && let Some(mode) = plan_mode(is, st.mode, st.base)
                    {
                        let from = std::mem::replace(&mut st.mode, mode);
                        if let Err(e) = lock(&self.0.store).mode_changed(thread_id, from, mode) {
                            eprintln!("{NAME}: failed to store its mode: {}", e.message);
                        }
                    }
                }
            }
            "session.step.failed" if is_root => {
                if d["error"]["type"] != "aborted" {
                    st.error = d["error"]["message"].as_str().map(str::to_owned);
                    st.limit = usage_limit(&d["error"]);
                }
            }
            "session.retry.scheduled" if is_root && usage_limit(&d["error"]) => {
                st.waits = true;
                let at = &d["at"];
                let at = at.as_i64().or_else(|| {
                    let at = chrono::DateTime::parse_from_rfc3339(at.as_str()?).ok()?;
                    Some(at.timestamp_millis())
                });
                let name = String::new();
                events.push(crate::resume::stopped(thread_id, name, at, true));
            }
            "permission.asked" => {
                events.extend(flush_msg(&mut st, thread_id));
                drop(st);
                let shared = lock(&self.0.store).shared_servers();
                st = s.state();
                let (ev, ask) = self.permission(&mut st, s, d, &shared);
                events.extend(ev);
                if ask {
                    status = Some(ThreadStatus::NeedsYou);
                }
            }
            "session.compaction.ended" if is_root => {
                events.push(compacted(thread_id));
                st.context = None;
                let done = st.compacting;
                drop(st);
                self.emit(thread_id, None, events);
                if done {
                    self.finish_turn(s, "succeeded", None);
                }
                return;
            }
            "session.compaction.failed" if is_root && st.compacting => {
                drop(st);
                let why = d["error"]["message"].as_str().map(str::to_owned);
                self.finish_turn(s, "failed", why);
                return;
            }
            "session.execution.succeeded" if is_root => {
                // A message that came just as it ended starts it again. Should it ever not, the
                // turn still ends.
                if !st.steers.is_empty() && !st.interrupting {
                    st.ends += 1;
                    st.over = Some(st.ends);
                    let over = st.over;
                    let (this, s, turn) = (self.clone(), s.clone(), st.turn.clone());
                    let grace = lock(&self.0.store).stop_grace;
                    tokio::spawn(async move {
                        tokio::time::sleep(grace).await;
                        let mut st = s.state();
                        // Only for this end: a step or a taken steer since then went on.
                        if st.turn == turn && st.over == over && !st.interrupting {
                            st.over = None;
                            drop(st);
                            this.finish_turn(&s, "succeeded", None);
                        }
                    });
                    drop(st);
                    self.emit(thread_id, None, events);
                    return;
                }
                drop(st);
                self.emit(thread_id, None, events);
                self.finish_turn(s, "succeeded", None);
                return;
            }
            "session.execution.interrupted" | "session.execution.failed" if is_root => {
                st.limit |= usage_limit(&d["error"]);
                drop(st);
                self.emit(thread_id, None, events);
                let reason = d["error"]["message"]
                    .as_str()
                    .or(d["reason"].as_str())
                    .map(str::to_owned);
                let outcome = ty.trim_start_matches("session.execution.");
                self.finish_turn(s, outcome, reason);
                return;
            }
            _ => {}
        }
        drop(st);
        self.emit(thread_id, status, events);
        self.spent(s, used);
    }

    /// OpenCode has settled a question that the user was not the one to answer: its card goes,
    /// as on Stop. One that Bunshn answers is no longer pending by now.
    fn settled(&self, s: &Session, mut st: std::sync::MutexGuard<'_, St>, d: &Value) {
        let found = st.pending.iter().find(|(_, (sid, req, _))| {
            d["sessionID"] == sid.as_str() && d["requestID"] == req.as_str()
        });
        let Some(approval_id) = found.map(|(id, _)| id.clone()) else {
            return;
        };
        st.pending.remove(&approval_id);
        lock(&self.0.approvals).remove(&approval_id);
        let status = self.still(&st, &s.thread_id);
        drop(st);
        let gone = denied(&s.thread_id, approval_id);
        lock(&self.0.store).emit_answer(&s.thread_id, status, vec![gone.clone()]);
        self.send_held(&s.thread_id, status, gone);
    }

    /// The thread of an approval that waits while no turn runs.
    pub fn asked_outside_turn(&self, approval_id: &ApprovalId) -> Option<ThreadId> {
        let thread_id = lock(&self.0.approvals).get(approval_id).cloned()?;
        let s = self.thread_state(&thread_id, |t| t.session.clone())?;
        let outside = s.state().turn.is_none();
        outside.then_some(thread_id)
    }

    /// A step of the goal's round used tokens, and the turn has cost so much. At the cap the
    /// round ends there, unless that was its last step.
    fn spent(&self, s: &Arc<Session>, used: Option<(u64, f64, bool)>) {
        let Some((tokens, usd, last)) = used else {
            return;
        };
        let left = {
            let mut store = lock(&self.0.store);
            store.goal_progress(&s.thread_id, tokens, false);
            store.goal_cost(&s.thread_id, usd)
        };
        if !left && !last {
            let (this, id) = (self.clone(), s.thread_id.clone());
            tokio::spawn(async move { this.interrupt(&id).await });
        }
    }

    /// A permission request: answered here for Bunshn's read-only tools, else an approval.
    fn permission(
        &self,
        st: &mut St,
        s: &Arc<Session>,
        d: &Value,
        shared: &[String],
    ) -> (Vec<Event>, bool) {
        let (Some(req), Some(sid)) = (d["id"].as_str(), d["sessionID"].as_str()) else {
            return (Vec::new(), false);
        };
        let action = d["action"].as_str().unwrap_or("tool").to_owned();
        let texts = |v: &'_ Value| -> Vec<String> {
            let list = v.as_array().into_iter().flatten();
            list.filter_map(Value::as_str).map(str::to_owned).collect()
        };
        let resources = texts(&d["resources"]);
        // The tool call it belongs to, if known.
        let source = d["source"]["id"].as_str();
        let call_id = source
            .filter(|c| !st.children.contains(sid) && st.tools.contains_key(*c))
            .map(str::to_owned);
        if action == ASK {
            return self.tool_asks(st, s, d, (sid, req), call_id);
        }
        let mut input = call_id
            .as_ref()
            .map(|c| st.tools[c].input.clone())
            .or_else(|| {
                let its = (sid.to_owned(), source?.to_owned());
                st.below.get(&its).cloned()
            })
            .filter(|v| v.is_object())
            .unwrap_or_else(|| json!({}));
        let call = matches!(action.as_str(), "bash" | "shell").then(|| as_call(&s.dir, &input));
        // It asks about the command or its parts; else the call is another one, such as a script's.
        let whole = input["command"].as_str().unwrap_or_default();
        let its = !resources.is_empty() && resources.iter().all(|r| whole.contains(r.as_str()));
        let call = call.flatten().filter(|_| its && input["code"].is_null());
        crate::allowed::clean(&mut input);
        // What it asks for can be more than its call says, such as a folder outside the project.
        let said = |r: &String| {
            input
                .as_object()
                .is_some_and(|o| o.values().any(|v| v == r))
        };
        if !resources.iter().all(said) {
            input["resources"] = json!(resources);
        }
        if let Some(files) = d["metadata"]["files"].as_array().filter(|f| !f.is_empty()) {
            // OpenCode's own account of what will change, in place of what the call says.
            let files = files.iter().map(|f| {
                let patch = f["patch"].as_str().unwrap_or_default();
                // Above the first hunk are only the file's names.
                let hunks = patch.find("@@ -").map_or(patch, |at| &patch[at..]);
                (f["file"].as_str().unwrap_or_default(), hunks.to_owned())
            });
            input = changes_input(&files.collect::<Vec<_>>());
        }
        // "Always" is a rule that OpenCode keeps for the whole project, wider than this call.
        let rule = texts(&d["save"]);
        if !rule.is_empty() {
            let covers = format!("{action} {} in this project, for good", rule.join(", "));
            input["always_allow"] = json!(covers);
        }
        let title = resources.join(", ");
        let mut events = Vec::new();
        if let Some(c) = &call_id {
            events.extend(start_tool(st, &s.thread_id, c));
        }
        // OpenCode has no reviewer. The whole command line counts, not the parts it asks about.
        let reads = st.mode == PermissionMode::Auto
            && matches!(action.as_str(), "bash" | "shell")
            && input["command"].as_str().is_some_and(only_reads);
        let own = crate::mcp::own_call(&action, shared);
        let listed = lock(&self.0.store).allows(&s.thread_id, call.as_ref());
        if reads || listed || own.is_some_and(crate::mcp::is_free_tool) {
            allow_once(s, sid, req);
            return (events, false);
        }
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        if call.is_some() {
            lock(&self.0.store).offer(&s.thread_id, &approval_id, call, &mut input);
        }
        st.pending
            .insert(approval_id.clone(), (sid.to_owned(), req.to_owned(), None));
        lock(&self.0.approvals).insert(approval_id.clone(), s.thread_id.clone());
        let tool_name = match own {
            Some(t) => format!("bunshn__{t}"),
            None => action.clone(),
        };
        events.push(Event::ApprovalRequested {
            thread_id: s.thread_id.clone(),
            approval_id,
            input_summary: summarize(&tool_name, &title, &input),
            input_json: approval_json(&input),
            tool_name,
            call_id,
        });
        (events, true)
    }

    /// A question of the check about a tool of a plugin or a tool server. Its input is the one
    /// the question names: in OpenCode's script tool the call is the script's.
    fn tool_asks(
        &self,
        st: &mut St,
        s: &Arc<Session>,
        d: &Value,
        (sid, req): (&str, &str),
        call_id: Option<String>,
    ) -> (Vec<Event>, bool) {
        let asked = &d["metadata"];
        let action = asked["tool"].as_str().unwrap_or("tool");
        let origin = match asked["server"].as_str() {
            None if asked["own"] == true => "OpenCode".to_owned(),
            server => opencode_asks::origin(server, &st.plugins),
        };
        let allowed = (st.mode, origin.clone(), action.to_owned());
        let mut events = Vec::new();
        if let Some(c) = &call_id {
            events.extend(start_tool(st, &s.thread_id, c));
        }
        let said = self.thread_state(&s.thread_id, |t| {
            t.allowed.retain(|a| a.0 == allowed.0);
            t.allowed.contains(&allowed)
        });
        // Only the tool servers have names of their own.
        let call = asked["server"].as_str();
        let call = call.and_then(|server| Call::tool(NAME, server, action, None, false));
        if said || lock(&self.0.store).allows(&s.thread_id, call.as_ref()) {
            allow_once(s, sid, req);
            return (events, false);
        }
        let approval_id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let pending = (sid.to_owned(), req.to_owned(), Some(allowed));
        st.pending.insert(approval_id.clone(), pending);
        lock(&self.0.approvals).insert(approval_id.clone(), s.thread_id.clone());
        let tool_name = opencode_asks::tool_name(action, &origin);
        let mut card = opencode_asks::card(&asked["input"]);
        if call.is_some() {
            lock(&self.0.store).offer(&s.thread_id, &approval_id, call, &mut card);
        }
        // The input is below a key of its own, so that it cannot pose as the card's fields.
        events.push(Event::ApprovalRequested {
            thread_id: s.thread_id.clone(),
            approval_id,
            input_summary: summarize(&tool_name, "", &asked["input"]),
            input_json: card.to_string(),
            tool_name,
            call_id,
        });
        (events, true)
    }
}

/// A command that can be on the list of what is allowed. Each runs in a shell of its own, in the
/// folder of the session or the one it names (tried on 2.7.0).
fn as_call(dir: &str, input: &Value) -> Option<Call> {
    let at = match &input["workdir"] {
        Value::Null => PathBuf::from(dir),
        at => Path::new(dir).join(at.as_str()?),
    };
    let rest = without(input, &["command", "workdir", "description", "timeout"]);
    Call::command(NAME, "shell", input["command"].as_str()?, &rest, &at)
}

/// The end of a card that the user did not answer.
fn denied(thread_id: &ThreadId, approval_id: ApprovalId) -> Event {
    Event::ApprovalResolved {
        approval_id,
        decision: ApprovalDecision::Deny,
        thread_id: thread_id.clone(),
    }
}

/// Answer a permission request with yes, for this call.
fn allow_once(s: &Session, sid: &str, req: &str) {
    reply(s, sid, req, json!({"decision": "once"}));
}

/// Answer a permission request, without waiting for that.
fn reply(s: &Session, sid: &str, req: &str, body: Value) {
    let (ep, dir, path) = (
        s.ep(),
        crate::http::encode(&s.dir),
        format!("/api/session/{sid}/permission/{req}/reply"),
    );
    tokio::spawn(async move {
        let h = [("x-opencode-directory", dir.as_str())];
        if let Err(e) = ep.request("POST", &path, Some(&body), &h).await {
            eprintln!("{NAME}: answering failed: {e:#}");
        }
    });
}

fn flush_msg(st: &mut St, thread_id: &ThreadId) -> Option<Event> {
    let (id, text) = st.msg.take()?;
    if let Some(g) = st.goal.as_mut().filter(|_| !text.trim().is_empty()) {
        g.reply.clone_from(&text);
    }
    (!text.trim().is_empty()).then(|| Event::MessageAppended {
        thread_id: thread_id.clone(),
        role: Role::Assistant,
        text,
        message_id: Some(id),
    })
}

fn start_tool(st: &mut St, thread_id: &ThreadId, call_id: &str) -> Option<Event> {
    let t = st.tools.get_mut(call_id)?;
    if t.started {
        return None;
    }
    t.started = true;
    Some(Event::ToolCallStarted {
        thread_id: thread_id.clone(),
        call_id: call_id.to_owned(),
        name: t.name.clone(),
        input_summary: summarize(&t.name, "", &t.input),
        input_json: input_json(&t.input),
    })
}

fn content_text(content: &Value) -> String {
    content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

impl ProviderAdapter for OpenCodeHttp {
    async fn send_turn(&self, ctx: ThreadCtx, turn_id: TurnId, text: String) {
        self.thread_state(&ctx.thread.id, |t| t.starting = true);
        let this = self.clone();
        tokio::spawn(async move { this.run_turn(ctx, turn_id, text).await });
    }

    async fn steer(&self, ctx: &ThreadCtx, text: &str) -> bool {
        let Some(s) = self.thread_state(&ctx.thread.id, |t| t.session.clone()) else {
            return false;
        };
        let sid = s.sid();
        let (path, mut body) = prompt_body(&s, ctx, &sid, text.to_owned()).await;
        let id = format!("msg_{}", uuid::Uuid::new_v4().simple());
        body["id"] = json!(id);
        body["delivery"] = json!("steer");
        {
            let mut st = s.state();
            let checking = st.goal.as_ref().is_some_and(|g| g.checking);
            if st.turn.is_none() || !st.stepped || st.compacting || st.interrupting || checking {
                return false;
            }
            st.steers.push(id.clone());
        }
        let turn = s.state().turn.clone();
        let sent = s.call("POST", &path, Some(&body)).await;
        if let Err(e) = &sent {
            eprintln!("{NAME}: steering: {e:#}");
            let mut st = s.state();
            st.steers.retain(|x| *x != id);
            // The execution ended and only waited for this one.
            if st.turn == turn && st.steers.is_empty() && !st.interrupting && st.over.is_some() {
                st.over = None;
                drop(st);
                self.finish_turn(&s, "succeeded", None);
            }
        }
        sent.is_ok()
    }

    async fn interrupt(&self, thread_id: &ThreadId) -> Result<(), ProtoError> {
        let session = self.thread_state(thread_id, |t| {
            t.interrupt_requested |= t.starting;
            t.session.clone().filter(|_| !t.starting)
        });
        let Some(s) = session else { return Ok(()) };
        // Every question that is open gets a no, also one that no turn waits for.
        let (asked, gone, status) = {
            let mut st = s.state();
            st.interrupting = st.turn.is_some();
            let asked: Vec<_> = st
                .pending
                .values()
                .map(|(sid, req, _)| (sid.clone(), req.clone()))
                .collect();
            let gone = self.close_pending(&mut st, thread_id, |_| false);
            (asked, gone, self.still(&st, thread_id))
        };
        if !gone.is_empty() {
            lock(&self.0.store).emit_answer(thread_id, status, gone);
        }
        for (sid, req) in asked {
            reply(&s, &sid, &req, json!({"decision": "reject"}));
        }
        let steers = {
            let mut st = s.state();
            if st.turn.is_none() {
                return Ok(());
            }
            st.interrupting = true;
            // Between two rounds of a goal the agent does nothing: the check sees it.
            if st.goal.as_ref().is_some_and(|g| g.checking) {
                return Ok(());
            }
            std::mem::take(&mut st.steers)
        };
        let sid = s.sid();
        // The kill timer starts first: a wedged server may never answer the interrupt.
        let killer = s.clone();
        let grace = lock(&self.0.store).stop_grace;
        tokio::spawn(async move {
            tokio::time::sleep(grace).await;
            let st = killer.state();
            if st.turn.is_some() && st.interrupting {
                drop(st);
                killer.kill();
            }
        });
        // Else it goes on with them.
        for id in steers {
            let path = format!("/api/session/{sid}/inbox/{id}");
            let _ = tokio::time::timeout(grace, s.call("DELETE", &path, None)).await;
        }
        let path = format!("/api/session/{sid}/interrupt");
        match tokio::time::timeout(grace, s.call("POST", &path, None)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => eprintln!("{NAME}: interrupt: {e:#}"),
            Err(_) => eprintln!("{NAME}: interrupt: no answer"),
        }
        Ok(())
    }

    async fn answer_approval(
        &self,
        approval_id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
    ) -> Result<Option<(ThreadId, String)>, ProtoError> {
        let thread_id = lock(&self.0.approvals)
            .remove(approval_id)
            .ok_or_else(|| bad("no such pending approval"))?;
        let s = self
            .thread_state(&thread_id, |t| t.session.clone())
            .ok_or_else(|| bad("approval is no longer pending"))?;
        let deny = decision == ApprovalDecision::Deny;
        let ((sid, req, allowed), turn) = {
            let mut st = s.state();
            let p = st
                .pending
                .remove(approval_id)
                .ok_or_else(|| bad("approval is no longer pending"))?;
            // Set before the reply: the agent may end the turn before the POST returns.
            st.denied |= deny && st.turn.is_some();
            (p, st.turn.clone())
        };
        let offered = lock(&self.0.store).lasting(approval_id);
        let word = match decision {
            ApprovalDecision::AllowOnce => "once",
            ApprovalDecision::AllowAlways if offered => "once",
            // Bunshn keeps that "Always": OpenCode's would last for the whole project, for good.
            ApprovalDecision::AllowAlways if allowed.is_some() => "once",
            ApprovalDecision::AllowAlways => "always",
            ApprovalDecision::Deny => "reject",
        };
        // Kept before the reply: the next call may ask before the POST returns.
        let always = allowed
            .clone()
            .filter(|_| decision == ApprovalDecision::AllowAlways && !offered);
        if let Some(a) = &always {
            self.thread_state(&thread_id, |t| t.allowed.push(a.clone()));
        }
        let mut body = json!({"decision": word});
        if let Some(m) = message {
            body["message"] = json!(m);
        }
        if let Err(e) = s
            .call(
                "POST",
                &format!("/api/session/{sid}/permission/{req}/reply"),
                Some(&body),
            )
            .await
        {
            if let Some(a) = &always {
                self.thread_state(&thread_id, |t| t.allowed.retain(|x| x != a));
            }
            // OpenCode has settled it meanwhile: there is nothing left to answer.
            if format!("{e:#}").contains(": HTTP 404") {
                let status = {
                    let mut st = s.state();
                    st.denied &= !deny;
                    self.still(&st, &thread_id)
                };
                let gone = denied(&thread_id, approval_id.clone());
                lock(&self.0.store).emit_answer(&thread_id, status, vec![gone]);
                return Ok(None);
            }
            // Keep it pending so the user can answer again, unless its turn ended meanwhile.
            let mut st = s.state();
            let lives = || {
                let now = self.thread_state(&thread_id, |t| t.session.clone());
                now.is_some_and(|c| c.generation == s.generation)
            };
            if st.turn == turn && (turn.is_some() || lives()) {
                st.denied &= !deny;
                st.pending.insert(approval_id.clone(), (sid, req, allowed));
                lock(&self.0.approvals).insert(approval_id.clone(), thread_id);
            } else {
                // Nobody else closes its card. During a turn the status is that turn's.
                let status = st.turn.is_none().then(|| self.still(&st, &thread_id));
                drop(st);
                let gone = denied(&thread_id, approval_id.clone());
                self.emit(&thread_id, status, vec![gone]);
            }
            return Err(internal(format!("{e:#}")));
        }
        // Looked at now: OpenCode may have settled others meanwhile.
        let status = self.still(&s.state(), &thread_id);
        lock(&self.0.store).emit_answer(
            &thread_id,
            status,
            vec![Event::ApprovalResolved {
                approval_id: approval_id.clone(),
                decision,
                thread_id: thread_id.clone(),
            }],
        );
        Ok(None)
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
            let ending = s.tree.ending();
            s.kill();
            ending
        })
    }

    fn left_at_work(&self) -> Vec<Left> {
        let threads = lock(&self.0.threads);
        let left = threads.iter().filter_map(|(id, t)| {
            let tree = &t.session.as_ref()?.tree;
            still_running(&self.0.store, id, tree)
        });
        left.collect()
    }

    async fn end_unused(&self, before: Before<'_>) {
        for (id, t) in lock(&self.0.threads).iter_mut() {
            if let Some(s) = &t.session
                && unused(&self.0.store, id, &s.tree, before(Some(id)))
            {
                s.kill();
                t.session = None;
            }
        }
    }

    async fn idle(&self) -> Vec<(ThreadId, i64)> {
        let threads = lock(&self.0.threads);
        let idle = threads.iter().filter_map(|(id, t)| {
            let tree = &t.session.as_ref()?.tree;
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
            s.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_skill_is_attached_where_it_stands() {
        let parts = |text: &str, asked: &str| {
            let named = crate::skills::mentioned(asked);
            let known = ["pdf".to_owned()];
            let parts = skill_parts(text, asked, named, &known).into_iter();
            parts
                .map(|p| (p["mention"]["start"].as_u64(), p["mention"]["end"].as_u64()))
                .collect::<Vec<_>>()
        };
        let at = |start, end| vec![(Some(start), Some(end))];
        assert_eq!(parts("é $pdf $no", "é $pdf $no"), at(2, 6));
        // Behind what Bunshn says, which names nothing, and behind a command.
        assert_eq!(parts("[$pdf]\n\n$pdf", "$pdf"), at(8, 12));
        assert_eq!(parts("with $pdf", "/go with $pdf"), at(5, 9));
        assert!(parts("something else", "$pdf").is_empty());
    }

    #[test]
    fn agents_models_and_variants() {
        let a = json!({"data": [
            {"id": "explorer", "name": "explorer", "mode": "subagent", "hidden": false},
            {"id": "title", "name": "title", "mode": "primary", "hidden": true},
            {"id": "orchestrator", "name": "orchestrator", "mode": "primary", "hidden": false,
             "description": "Leads"}]});
        let agents = parse_agents(&a);
        assert_eq!(agents.len(), 2);
        assert_eq!(
            (agents[0].id.as_str(), agents[0].subagent),
            ("orchestrator", false)
        );
        assert!(agents[1].subagent);

        let m = json!({"data": [
            {"id": "glm", "providerID": "go", "name": "GLM", "limit": {"context": 1000},
             "variants": [{"id": "low"}, {"id": "high"}]},
            {"id": "off", "providerID": "go", "enabled": false}]});
        let (models, limits) = parse_models(&m);
        assert_eq!(models.len(), 1);
        assert_eq!(models[0].id, "go/glm");
        assert_eq!(limits["go/glm"].0, Some(1000));
        assert_eq!(
            pick_variant(&limits["go/glm"].1, Some(Effort::XHigh), true).as_deref(),
            Some("high")
        );
        assert_eq!(
            pick_variant(&limits["go/glm"].1, Some(Effort::Medium), false).as_deref(),
            Some("low")
        );
        assert_eq!(
            model_ref("openrouter/a/b", Some("high")),
            Some(json!({"providerID": "openrouter", "id": "a/b", "variant": "high"}))
        );
        assert_eq!(
            model_ref("go/glm#persistent", None),
            Some(json!({"providerID": "go", "id": "glm"}))
        );
    }
}
