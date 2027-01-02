//! Shared tools: MCP servers that the user sets up once in Bunshn, for the agents of every
//! harness. Agents reach them through Bunshn's own MCP server (`mcp.rs`), as `server__tool`.
//!
//! A server starts at its first call; until then agents get the list of tools that it gave when
//! it was set up. All threads use one copy, unless the user wants one for each thread.
//!
//! The server asks the user before a tool runs, by the thread's permission mode, and no harness
//! does. Keys and sign-ins (`oauth.rs`) live in `<data>/tools.json`, an owner-only file, encrypted
//! (`vault.rs`). Neither agents nor clients get them: what goes to an agent is searched for them (`clean`). They go to `curl` on stdin, so they never show in a process list.

use crate::limited::Lines;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
    },
    time::Duration,
};

use bunshn_client::words::{ALWAYS, FROM_SCRIPT, LANGUAGE_SERVER, command_words as words};
use bunshn_protocol::{
    ApprovalDecision, ApprovalId, FoundTool, PermissionMode, ProtoError, Provider, Response,
    Secret, SharedTool, ThreadId, ToolCheck, ToolNeeds, ToolServerState, ToolSource,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt as _, BufReader},
    process::Command,
    sync::{Notify, mpsc, oneshot},
    time::timeout,
};

use crate::{
    allowed::Call,
    job::{self, Tree},
    oauth, runs,
    store::{Store, bad, internal, lock, now_ms},
    vault,
};

const FILE: &str = "tools.json";
/// `npx` and `uvx` may first download the tool.
const START: Duration = Duration::from_secs(60);
/// A call, and the wait for the user before it. Codex gives up a minute later.
const CALL: Duration = Duration::from_secs(600);
/// A result has to fit in a frame (`MAX_FRAME`) beside what goes around it.
const RESULT_MAX: usize = 8 << 20;
/// The longest name, so that what each harness puts before it still fits in 64 characters.
const NAME_MAX: usize = 50;

/// One MCP server as the user set it up.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Def {
    /// The program and its arguments; empty for a server on the web.
    #[serde(default)]
    command: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    /// Environment variables of the program, or headers for the web server.
    #[serde(default)]
    keys: BTreeMap<String, String>,
    /// The keys that an agent asked the user for. It does not start without them.
    #[serde(default)]
    asked: Vec<String>,
    /// The user signed in to it through the browser.
    #[serde(default)]
    grant: Option<oauth::Grant>,
    on: bool,
    per_thread: bool,
    /// What it listed the last time it started; `None` until it has.
    #[serde(default)]
    tools: Option<Vec<Value>>,
}

impl Def {
    /// The keys that the user still has to give, or give again.
    fn missing(&self) -> Vec<String> {
        let missing = self.asked.iter().filter(|k| !self.keys.contains_key(*k));
        let lost = self.keys.iter().filter(|(_, v)| vault::is_sealed(v));
        missing.chain(lost.map(|(k, _)| k)).cloned().collect()
    }

    /// Whether it has a key or a sign-in that cannot be decrypted.
    fn locked(&self) -> bool {
        let grant = self.grant.iter().map(|g| &g.access);
        self.keys.values().chain(grant).any(|s| vault::is_sealed(s))
    }

    /// What is encrypted in the file.
    fn sealed(&mut self) -> impl Iterator<Item = &mut String> {
        let grant = self.grant.iter_mut().flat_map(oauth::Grant::sealed);
        self.keys.values_mut().chain(grant)
    }

    /// Put in the keys that the user gave, of those that were asked for.
    fn give(&mut self, given: Vec<(String, Secret)>) -> Result<(), String> {
        for (name, Secret(key)) in given {
            let key = key.trim();
            if key.is_empty() || !self.asked.contains(&name) {
                continue;
            }
            if odd(key) {
                return Err(format!("the user's {name} has a line break in it"));
            }
            let token = self.url.is_some() && name.eq_ignore_ascii_case("Authorization");
            let key = match token && !key.contains(' ') {
                true => format!("Bearer {key}"),
                false => key.to_owned(),
            };
            self.keys.retain(|k, _| !k.eq_ignore_ascii_case(&name));
            if token {
                self.grant = None;
            }
            self.keys.insert(name, key);
        }
        Ok(())
    }

    /// What no agent may see.
    fn secrets(&self) -> Vec<String> {
        let keys = self.keys.iter();
        let keys = keys.filter(|(k, _)| self.asked.contains(k) || secret_name(k));
        let keys = keys.map(|(_, v)| v.split_once(' ').map_or(v.as_str(), |(_, v)| v));
        let grant = self.grant.iter();
        let grant = grant.flat_map(|g| [Some(&*g.access), g.refresh.as_deref()]);
        let all = keys.chain(grant.flatten());
        // Hiding a very short one would tear up other words.
        let all = all.filter(|s| s.len() >= 6);
        all.flat_map(|s| [s.to_owned(), crate::http::encode(s)])
            .collect()
    }
}

/// What no agent may see of any shared tool.
pub fn secrets(defs: &Defs) -> Vec<String> {
    lock(defs).values().flat_map(Def::secrets).collect()
}

/// Take `secrets` out of all text in `v`.
pub(crate) fn clean(v: &mut Value, secrets: &[String]) {
    match v {
        Value::String(s) => clean_text(s, secrets),
        Value::Array(a) => a.iter_mut().for_each(|v| clean(v, secrets)),
        Value::Object(o) => o.values_mut().for_each(|v| clean(v, secrets)),
        _ => {}
    }
}

pub(crate) fn clean_text(text: &mut String, secrets: &[String]) {
    for s in secrets {
        if text.contains(s) {
            *text = text.replace(s, "[secret]");
        }
    }
}

/// Whether `API_KEY`, `--access-token` or `apiKey` names a secret. `KEY_FILE` does not.
fn secret_name(name: &str) -> bool {
    let mut words = name.split(|c: char| !c.is_ascii_alphanumeric());
    let last = words.rfind(|w| !w.is_empty()).unwrap_or_default();
    let last = last.to_ascii_lowercase();
    let ends = [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "pwd",
        "authorization",
        "credential",
        "credentials",
    ];
    ends.iter().any(|e| last.ends_with(e))
}

/// What the usual keys begin with.
const SECRET_STARTS: [&str; 10] = [
    "ghp_",
    "gho_",
    "github_pat_",
    "glpat-",
    "sk-",
    "sk_",
    "xox",
    "AKIA",
    "Bearer ",
    "eyJ",
];

/// Whether `text` seems to have a key or a password written out in it.
pub(crate) fn written_key(text: &str) -> bool {
    let long = |v: &str| v.len() >= 16 && v.bytes().any(|b| b.is_ascii_digit());
    let known = |v: &str| SECRET_STARTS.iter().any(|s| v.starts_with(s.trim_end())) && long(v);
    let quotes = |c: char| "\"'`,;()[]{}<>".contains(c);
    let mut before = "";
    for word in text.split_whitespace().map(|w| w.trim_matches(quotes)) {
        let bearer = before.eq_ignore_ascii_case("bearer") && long(word);
        let login = word.split_once("://").is_some_and(|(_, rest)| {
            let host = rest.split('/').next().unwrap_or_default();
            let user = host.rsplit_once('@').and_then(|(u, _)| u.split_once(':'));
            user.is_some_and(|(_, p)| !p.is_empty() && !p.starts_with(['$', '<', '{', '*']))
        });
        // `API_KEY=...`; what a name alone stands for, such as `KEY=value`, is no key.
        let mut parts = word
            .split(['=', ':', '&', '?'])
            .map(|p| p.trim_matches(quotes));
        let mut name = parts.next().unwrap_or_default();
        let mut named = known(name);
        for value in parts {
            let digits = value.bytes().any(|b| b.is_ascii_digit());
            named |= known(value)
                || (secret_name(name)
                    && value.len() >= 8
                    && digits
                    && !value.starts_with(['$', '%', '/', '.']));
            name = value;
        }
        if bearer || login || named {
            return true;
        }
        before = word;
    }
    text.contains("PRIVATE KEY-----")
}

/// The name of a secret that is written out in a command or an address, if there is one.
fn written_secret(def: &Def) -> Option<String> {
    let bad = |name: &str, value: &str| {
        let named = secret_name(name) && !value.is_empty();
        let known = SECRET_STARTS.iter().any(|s| value.starts_with(s));
        !value.starts_with("${") && (named || known)
    };
    if let Some(url) = &def.url {
        let host = host(url);
        if host.contains('@') {
            return Some("a password".into());
        }
        let query = url.split_once('?').map_or("", |(_, q)| q);
        let mut pairs = query.split(['&', '#']).filter_map(|p| p.split_once('='));
        return pairs.find(|(k, v)| bad(k, v)).map(|(k, _)| k.to_owned());
    }
    let mut before = "";
    for word in &def.command {
        let (name, value) = word.split_once('=').unwrap_or((before, word));
        let flag = before.starts_with('-') || word.contains('=');
        if bad(if flag { name } else { "" }, value) && !value.starts_with('-') {
            return Some(match name.is_empty() {
                true => "a key".into(),
                false => name.to_owned(),
            });
        }
        before = word;
    }
    None
}

pub type Defs = Arc<Mutex<BTreeMap<String, Def>>>;

/// The servers whose tools agents get from Bunshn, so that they leave their own copy alone.
pub fn names(defs: &Defs) -> Vec<String> {
    let defs = lock(defs);
    let live = defs.iter().filter(|(_, d)| d.on && d.tools.is_some());
    live.map(|(name, _)| name.clone()).collect()
}

pub enum Fail {
    /// It wants a key or a sign-in, or another one.
    SignIn(Refusal),
    /// It did not get the call: trying again does no harm.
    Gone,
    Other(String),
}

#[derive(Default)]
pub struct Refusal {
    /// Its `WWW-Authenticate` header.
    wants: Option<String>,
    /// The sign-in that was sent. Another call may have renewed it since.
    sent: Option<String>,
}

impl Fail {
    fn text(&self) -> String {
        match self {
            Fail::SignIn(_) => "it needs you to sign in again, or another key".into(),
            Fail::Gone => "it is not running".into(),
            Fail::Other(e) => e.clone(),
        }
    }
}

// ---- connections -----------------------------------------------------------------------------

/// The two ends of a local server's stdio.
struct Pipe {
    tx: mpsc::UnboundedSender<String>,
    waiting: Mutex<HashMap<u64, oneshot::Sender<Value>>>,
    stderr: Arc<Mutex<String>>,
    ended: AtomicBool,
}

/// A request without an answer yet. When nobody waits for it any more, the server hears so.
struct Waiting<'a>(&'a Pipe, u64);

impl Drop for Waiting<'_> {
    fn drop(&mut self) {
        if lock(&self.0.waiting).remove(&self.1).is_some() {
            let gone = json!({"jsonrpc": "2.0", "method": "notifications/cancelled",
                "params": {"requestId": self.1}});
            let _ = self.0.tx.send(gone.to_string());
        }
    }
}

impl Pipe {
    fn heard(&self, line: &str) {
        let Ok(mut v) = serde_json::from_str::<Value>(line) else {
            return;
        };
        match (v["method"].as_str(), v.get("id").cloned()) {
            (Some(method), Some(id)) => {
                let reply = match method {
                    "ping" => json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                    _ => json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32601, "message": "not supported"}}),
                };
                let _ = self.tx.send(reply.to_string());
            }
            (None, Some(id)) => {
                let waiting = id.as_u64().and_then(|id| lock(&self.waiting).remove(&id));
                if let Some(tx) = waiting {
                    let _ = tx.send(v.take());
                }
            }
            _ => {}
        }
    }
}

enum Way {
    Local {
        pipe: Arc<Pipe>,
        tree: Arc<Tree>,
        _child: Box<tokio::process::Child>,
    },
    Web {
        url: String,
        headers: Vec<(String, String)>,
        /// From the user's sign-in, if there is one.
        token: Mutex<Option<String>>,
        /// The session the server gave us.
        session: Mutex<Option<String>>,
        ended: AtomicBool,
    },
}

struct Link {
    way: Way,
    next: AtomicU64,
    used: AtomicI64,
    busy: AtomicU64,
}

/// `${NAME}` and `${NAME:-default}` from the environment, as Claude Code reads its settings.
fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((name, tail)) = after.split_once('}') else {
            break;
        };
        let (name, default) = name.split_once(":-").unwrap_or((name, ""));
        out.push_str(before);
        out.push_str(&std::env::var(name).unwrap_or_else(|_| default.to_owned()));
        rest = tail;
    }
    out + rest
}

/// The same, with a server's own keys before the environment.
fn fill(s: &str, keys: &BTreeMap<String, String>, change: impl Fn(&str) -> String) -> String {
    let mut out = s.to_owned();
    for (k, v) in keys {
        out = out.replace(&format!("${{{k}}}"), &change(v));
    }
    out
}

/// Nothing that could end a line of what `curl` reads.
pub fn odd(s: &str) -> bool {
    s.chars().any(char::is_control)
}

pub fn local_only(url: &str) -> bool {
    let host = url.split("://").nth(1).unwrap_or_default();
    let host = host.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    if host.contains('@') {
        return false;
    }
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host.split(':').next().unwrap_or_default(),
    };
    matches!(name, "127.0.0.1" | "localhost" | "::1")
}

/// Whether a key can go there without anyone on the way reading it.
fn safe(url: &str) -> bool {
    !url.starts_with("http://") || local_only(url)
}

const UNSAFE: &str = "a key would travel unprotected to an http address; use https";

impl Link {
    #[allow(clippy::disallowed_methods)]
    fn open(def: &Def, cwd: &Path) -> Result<Link, Fail> {
        if !def.missing().is_empty() || def.locked() {
            return Err(Fail::SignIn(Refusal::default()));
        }
        let other = |e: String| Fail::Other(e);
        let keys = def.keys.iter().map(|(k, v)| (k.clone(), expand(v)));
        let way = if let Some(url) = &def.url {
            // A key with a place in the address is no header too.
            let keys = keys.filter(|(k, _)| !url.contains(&format!("${{{k}}}")));
            let url = expand(&fill(url, &def.keys, crate::http::encode));
            let token = def.grant.as_ref().map(|g| g.access.clone());
            let headers: Vec<_> = keys.collect();
            let secret = token.is_some() || !headers.is_empty();
            if secret && !safe(&url) {
                return Err(other(UNSAFE.into()));
            }
            if odd(&url)
                || token.as_deref().is_some_and(odd)
                || headers.iter().any(|(k, v)| odd(k) || odd(v))
            {
                return Err(other("its address or key has a line break in it".into()));
            }
            Way::Web {
                url,
                headers,
                token: Mutex::new(token),
                session: Mutex::default(),
                ended: AtomicBool::new(false),
            }
        } else {
            let mut words = def
                .command
                .iter()
                .map(|w| expand(&fill(w, &def.keys, str::to_owned)));
            let program = words.next().unwrap_or_default();
            let bin = if Path::new(&program).components().count() > 1 {
                program.clone().into()
            } else {
                // Finds npx.cmd and the like on Windows.
                crate::acp_adapter::resolve_program("", &program)
            };
            let mut cmd = Command::new(bin);
            cmd.args(words)
                .envs(keys)
                .current_dir(cwd)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true);
            job::prepare(&mut cmd);
            job::skip_current_dir(&mut cmd);
            let mut child = cmd
                .spawn()
                .map_err(|e| other(format!("{program} could not start: {e}")))?;
            let tree = Arc::new(job::contain(&child));
            // Weak: the reader must not keep the tree from being let go.
            let end = Arc::downgrade(&tree);
            let mut stdin = child.stdin.take().expect("piped");
            let mut lines = Lines::new(BufReader::new(child.stdout.take().expect("piped")));
            let stderr = Arc::new(Mutex::new(String::new()));
            let told =
                crate::acp::keep_stderr_tail(child.stderr.take().expect("piped"), stderr.clone());
            let (tx, mut rx) = mpsc::unbounded_channel::<String>();
            tokio::spawn(async move {
                while let Some(line) = rx.recv().await {
                    let sent = stdin.write_all(format!("{line}\n").as_bytes()).await;
                    if sent.is_err() || stdin.flush().await.is_err() {
                        break;
                    }
                }
            });
            let pipe = Arc::new(Pipe {
                tx,
                waiting: Mutex::default(),
                stderr,
                ended: AtomicBool::new(false),
            });
            let p = pipe.clone();
            tokio::spawn(async move {
                let refused = loop {
                    match lines.next_line().await {
                        Ok(Some(line)) => p.heard(&line),
                        Ok(None) => break None,
                        Err(e) => {
                            if let Some(tree) = end.upgrade() {
                                tree.kill();
                            }
                            break Some(e.to_string());
                        }
                    }
                };
                // Let the last of stderr arrive: it says why the server ended.
                let _ = timeout(Duration::from_millis(500), told).await;
                if let Some(why) = refused {
                    *lock(&p.stderr) = why;
                }
                let mut waiting = lock(&p.waiting);
                p.ended.store(true, Ordering::SeqCst);
                waiting.clear();
            });
            Way::Local {
                pipe,
                tree,
                _child: Box::new(child),
            }
        };
        Ok(Link {
            way,
            next: AtomicU64::new(1),
            used: AtomicI64::new(now_ms()),
            busy: AtomicU64::new(0),
        })
    }

    /// The sign-in was renewed.
    fn set_token(&self, new: Option<String>) {
        if let Way::Web { token, .. } = &self.way {
            *lock(token) = new;
        }
    }

    fn ended(&self) -> bool {
        match &self.way {
            Way::Local { pipe, .. } => pipe.ended.load(Ordering::SeqCst),
            Way::Web { ended, .. } => ended.load(Ordering::SeqCst),
        }
    }

    fn stop(&self) {
        if let Way::Local { tree, .. } = &self.way {
            tree.kill();
        }
    }

    async fn ask(&self, method: &str, params: Value, limit: Duration) -> Result<Value, Fail> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let msg = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let slow = || Fail::Other(format!("no answer in {} s", limit.as_secs()));
        let mut v = match &self.way {
            Way::Local { pipe, .. } => {
                let (tx, rx) = oneshot::channel();
                {
                    let mut waiting = lock(&pipe.waiting);
                    if pipe.ended.load(Ordering::SeqCst) {
                        return Err(Fail::Gone);
                    }
                    waiting.insert(id, tx);
                }
                let _waiting = Waiting(pipe, id);
                let _ = pipe.tx.send(msg.to_string());
                match timeout(limit, rx).await.map_err(|_| slow())? {
                    Ok(v) => v,
                    Err(_) => {
                        let why = lock(&pipe.stderr).trim().to_owned();
                        let last = why.lines().last().unwrap_or_default();
                        return Err(Fail::Other(format!("it ended: {last}")));
                    }
                }
            }
            Way::Web { .. } => self.post(msg, limit).await?.ok_or_else(slow)?,
        };
        if let Some(e) = v.get("error") {
            let text = e["message"].as_str().map(str::to_owned);
            return Err(Fail::Other(text.unwrap_or_else(|| e.to_string())));
        }
        Ok(v["result"].take())
    }

    async fn tell(&self, method: &str) -> Result<(), Fail> {
        let msg = json!({"jsonrpc": "2.0", "method": method});
        match &self.way {
            Way::Local { pipe, .. } => {
                let _ = pipe.tx.send(msg.to_string());
            }
            Way::Web { .. } => {
                self.post(msg, START).await?;
            }
        }
        Ok(())
    }

    /// Send one message to a web server: its answer to it, if it gave one.
    async fn post(&self, msg: Value, limit: Duration) -> Result<Option<Value>, Fail> {
        let Way::Web {
            url,
            headers,
            token,
            session,
            ended,
        } = &self.way
        else {
            return Ok(None);
        };
        use crate::forge::quote;
        let known = lock(session).clone();
        let sent = lock(token).clone();
        let token = sent.as_ref().map(|t| format!("Bearer {t}"));
        let mut cfg = vec![
            format!("url = {}", quote(url)),
            format!("data = {}", quote(&msg.to_string())),
        ];
        let line = |k: &str, v: &str| format!("header = {}", quote(&format!("{k}: {v}")));
        cfg.push(line("Content-Type", "application/json"));
        cfg.extend(headers.iter().map(|(k, v)| line(k, v)));
        cfg.extend(token.iter().map(|t| line("Authorization", t)));
        cfg.extend(known.iter().map(|s| line("Mcp-Session-Id", s)));
        let answer = curl(cfg, limit).await?;
        match answer.code {
            200..300 | 404 | 405 if answer.html => {
                let why = "that is a web page, not a tool; look for an address that ends in /mcp";
                return Err(Fail::Other(why.into()));
            }
            200..300 => {}
            401 | 403 => {
                let wants = answer.wants;
                return Err(Fail::SignIn(Refusal { wants, sent }));
            }
            // It has forgotten the session, and so did nothing.
            404 if known.is_some() => {
                ended.store(true, Ordering::SeqCst);
                return Err(Fail::Gone);
            }
            404 | 405 => return Err(Fail::Other("there is no tool at that address".into())),
            code => return Err(Fail::Other(format!("it answered HTTP {code}"))),
        }
        if answer.session.is_some() {
            *lock(session) = answer.session;
        }
        let id = msg.get("id");
        let mut all = answer.messages.into_iter();
        Ok(all.find(|m| id.is_some() && m.get("id") == id && m.get("method").is_none()))
    }

    /// Say hello and get the list of tools.
    async fn greet(&self) -> Result<Vec<Value>, Fail> {
        let hello = json!({"protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "bunshn", "version": env!("CARGO_PKG_VERSION")}});
        self.ask("initialize", hello, START).await?;
        self.tell("notifications/initialized").await?;
        let (mut all, mut params) = (Vec::new(), json!({}));
        // A server that never ends its list must not hold us for ever.
        for _ in 0..50 {
            let mut page = self.ask("tools/list", params, START).await?;
            if let Value::Array(tools) = page["tools"].take() {
                all.extend(tools);
            }
            match page["nextCursor"].as_str() {
                Some(next) => params = json!({"cursor": next}),
                None => break,
            }
        }
        Ok(all)
    }
}

/// Ask a web server with `curl`, which gets its settings on stdin: they hold keys.
/// shortcut: `curl` runs until the server closes its answer, move to a stream if one shows up
/// that keeps it open.
pub async fn curl(request: Vec<String>, limit: Duration) -> Result<Answer, Fail> {
    let mut cfg = vec![
        "silent".to_owned(),
        "show-error".to_owned(),
        "include".to_owned(),
        "globoff".to_owned(),
        "proto = \"=http,https\"".to_owned(),
        "connect-timeout = 10".to_owned(),
        format!("max-time = {}", limit.as_secs()),
        "header = \"Accept: application/json, text/event-stream\"".to_owned(),
        "header = \"User-Agent: bunshn\"".to_owned(),
        // Without it curl waits for a "100 Continue" before a long body.
        "header = \"Expect:\"".to_owned(),
    ];
    cfg.extend(request);
    let cfg = cfg.join("\n") + "\n";
    let ran = tokio::task::spawn_blocking(move || {
        let cmd = crate::checkpoint::system_curl()?;
        let limit = limit + Duration::from_secs(5);
        crate::checkpoint::run_with(cmd, Some(cfg.as_bytes()), limit)
    });
    let out = match ran.await {
        Ok(Ok(out)) => out,
        Ok(Err(e)) => return Err(Fail::Other(format!("curl: {e:#}"))),
        Err(e) => return Err(Fail::Other(e.to_string())),
    };
    if !out.ok {
        let why = out.stderr.trim();
        return Err(Fail::Other(match why {
            w if w.contains("(6)") => "there is no such address".into(),
            w => w.to_owned(),
        }));
    }
    Ok(Answer::read(&String::from_utf8_lossy(&out.stdout)))
}

/// What `curl --include` printed.
#[derive(Default)]
pub struct Answer {
    pub code: u16,
    session: Option<String>,
    /// `WWW-Authenticate`.
    pub wants: Option<String>,
    html: bool,
    pub messages: Vec<Value>,
}

impl Answer {
    fn read(text: &str) -> Answer {
        let text = text.replace("\r\n", "\n");
        let mut out = Answer::default();
        let mut rest = text.as_str();
        let mut stream = false;
        // A proxy's answer or "100 Continue" can come before the real one.
        while rest.starts_with("HTTP/") {
            let (head, body) = rest.split_once("\n\n").unwrap_or((rest, ""));
            let mut lines = head.lines();
            let status = lines.next().and_then(|l| l.split(' ').nth(1));
            out.code = status.and_then(|c| c.parse().ok()).unwrap_or_default();
            for (k, v) in lines.filter_map(|l| l.split_once(':')) {
                match k.to_ascii_lowercase().as_str() {
                    "mcp-session-id" => out.session = Some(v.trim().to_owned()),
                    "www-authenticate" => out.wants = Some(v.trim().to_owned()),
                    "content-type" => {
                        stream = v.contains("text/event-stream");
                        out.html = v.contains("text/html");
                    }
                    _ => {}
                }
            }
            rest = body;
        }
        let parse = |s: &str| serde_json::from_str(s).ok();
        out.messages = if stream {
            let events = rest.split("\n\n").map(|event| {
                let data = event.lines().filter_map(|l| l.strip_prefix("data:"));
                data.collect::<Vec<_>>().join("\n")
            });
            events.filter_map(|e| parse(&e)).collect()
        } else {
            parse(rest).into_iter().collect()
        };
        out
    }
}

// ---- the servers -----------------------------------------------------------------------------

type Key = (String, Option<ThreadId>);
type Slot = Arc<tokio::sync::Mutex<Option<Arc<Link>>>>;

struct Ask {
    thread: ThreadId,
    /// What "always" stands for.
    always: String,
    /// The answer, with the keys that the user gave.
    tx: oneshot::Sender<Result<Vec<(String, Secret)>, String>>,
}

struct Inner {
    store: Arc<Mutex<Store>>,
    data: PathBuf,
    /// Locked after the store, never before it.
    defs: Defs,
    links: Mutex<HashMap<Key, Slot>>,
    /// Why a server did not start the last time.
    failed: Mutex<HashMap<String, (ToolServerState, String)>>,
    asks: Mutex<HashMap<ApprovalId, Ask>>,
    /// The tools that need no question again in a thread, until the server stops.
    always: Mutex<HashSet<(ThreadId, String)>>,
    /// Calls under way, by the thread and the harness's number for the call.
    calls: Mutex<HashMap<(ThreadId, String), Arc<Notify>>>,
    /// What the user is setting up.
    drafts: Mutex<HashMap<String, Draft>>,
    /// Held while a sign-in is renewed: most sites take each renewal token only once.
    /// shortcut: one for all tools, give each its own if a slow site holds up the others.
    renewing: tokio::sync::Mutex<()>,
}

/// An MCP server that is not kept yet.
#[derive(Clone)]
struct Draft {
    def: Def,
    name: String,
    /// It is shared already, and gets this key or sign-in.
    again: bool,
    /// The keys that another key does not replace, unless it has the same name.
    keep: BTreeMap<String, String>,
    site: Option<oauth::Site>,
    flow: Option<oauth::Flow>,
    at: i64,
}

/// How long the server remembers a draft.
const DRAFT: i64 = 3_600_000;

#[derive(Clone)]
pub struct Shared(Arc<Inner>);

/// A call that can be cancelled. A script that is stopped drops its call.
struct Listed<'a>(&'a Shared, (ThreadId, String));

impl Drop for Listed<'_> {
    fn drop(&mut self) {
        lock(&self.0.0.calls).remove(&self.1);
    }
}

/// The question of a call. It goes with the call.
struct Question<'a>(&'a Shared, ApprovalId);

impl Drop for Question<'_> {
    fn drop(&mut self) {
        self.0.settle(&self.1, ApprovalDecision::Deny);
    }
}

struct Busy(Arc<Link>);

impl Busy {
    fn new(link: Arc<Link>) -> Self {
        link.busy.fetch_add(1, Ordering::SeqCst);
        Self(link)
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.used.store(now_ms(), Ordering::SeqCst);
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

const BAD_NAME: &str = "a name has only letters, digits, - and _, at most 32 of them";

/// The tools with which agents see to the servers themselves.
pub fn manages(tool: &str) -> bool {
    tool == "list_mcp_servers" || tool.ends_with("_mcp_server")
}

fn valid_name(name: &str) -> bool {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    !name.is_empty()
        && name.len() <= 32
        && name.chars().all(ok)
        && !name.contains("__")
        && !name.ends_with('_')
        && !name.eq_ignore_ascii_case(crate::mcp::NAME)
}

/// The name agents call a tool by.
fn exposed(server: &str, tool: &str) -> String {
    use std::hash::{Hash as _, Hasher as _};
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let plain: String = tool.chars().map(|c| if ok(c) { c } else { '_' }).collect();
    let name = format!("{server}__{plain}");
    if name.len() <= NAME_MAX && plain == tool {
        return name;
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    tool.hash(&mut h);
    let cut = name.len().min(NAME_MAX - 9);
    format!("{}_{:08x}", &name[..cut], h.finish() as u32)
}

impl Shared {
    pub fn new(store: Arc<Mutex<Store>>, data: PathBuf) -> Self {
        let file = data.join(FILE);
        let read = match std::fs::read(&file) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(e) => Err(e.to_string()),
            Ok(b) => serde_json::from_slice(&b).map_err(|e| e.to_string()),
        };
        let mut defs: BTreeMap<String, Def> = read.unwrap_or_else(|e| {
            // The next change would write over it.
            let _ = std::fs::rename(&file, data.join("tools.json.bad"));
            eprintln!("shared tools: {FILE} cannot be read, kept as tools.json.bad: {e}");
            BTreeMap::new()
        });
        let mut secrets = defs.values_mut().flat_map(Def::sealed);
        let plain = secrets.any(|s| !vault::is_sealed(s));
        drop(secrets);
        let me = Self(Arc::new(Inner {
            store,
            data,
            defs: Arc::new(Mutex::new(defs)),
            links: Mutex::default(),
            failed: Mutex::default(),
            asks: Mutex::default(),
            always: Mutex::default(),
            calls: Mutex::default(),
            drafts: Mutex::default(),
            renewing: Default::default(),
        }));
        me.unlock();
        // An older version, or one without a keychain, left them so.
        if plain
            && vault::on()
            && let Err(e) = me.edit(|_| Ok(()))
        {
            eprintln!("shared tools: {}", e.message);
        }
        me
    }

    /// Decrypt what is not yet: the user may have unlocked the keychain since.
    fn unlock(&self) {
        let mut defs = lock(&self.0.defs);
        let secrets = defs.values_mut().flat_map(Def::sealed);
        secrets.for_each(vault::open);
    }

    pub fn defs(&self) -> Defs {
        self.0.defs.clone()
    }

    fn edit(
        &self,
        change: impl FnOnce(&mut BTreeMap<String, Def>) -> Result<(), ProtoError>,
    ) -> Result<(), ProtoError> {
        let mut defs = lock(&self.0.defs);
        let mut new = defs.clone();
        change(&mut new)?;
        let tmp = self.0.data.join(format!("{FILE}.tmp"));
        let mut kept = new.clone();
        let mut secrets = kept.values_mut().flat_map(Def::sealed);
        secrets.try_for_each(vault::seal).map_err(internal)?;
        drop(secrets);
        let bytes = serde_json::to_vec_pretty(&kept).map_err(internal)?;
        crate::identity::write_private(&tmp, &bytes).map_err(internal)?;
        std::fs::rename(&tmp, self.0.data.join(FILE)).map_err(internal)?;
        *defs = new;
        Ok(())
    }

    /// For the client.
    pub fn all(&self) -> Response {
        Response::SharedTools {
            tools: self.list(),
            keychain: vault::on(),
        }
    }

    pub fn list(&self) -> Vec<SharedTool> {
        self.unlock();
        let failed = lock(&self.0.failed).clone();
        let defs = lock(&self.0.defs);
        let one = |(name, d): (&String, &Def)| {
            let (state, error) = match failed.get(name) {
                _ if !d.on => (ToolServerState::Off, None),
                Some((state, why)) => (*state, Some(why.clone())),
                // It waits for the user's key or sign-in.
                None if d.tools.is_none() || d.locked() => (ToolServerState::SignIn, None),
                None => (ToolServerState::Ready, None),
            };
            SharedTool {
                name: name.clone(),
                on: d.on,
                per_thread: d.per_thread,
                state,
                tools: d.tools.as_ref().map(|t| t.len() as u32),
                error,
                signed_in: d.grant.is_some(),
            }
        };
        defs.iter().map(one).collect()
    }

    // ---- setting one up ----

    /// Try an MCP server that is not kept yet, or one that needs another key or sign-in.
    pub async fn check_new(
        &self,
        source: ToolSource,
        codex: &std::ffi::OsStr,
    ) -> Result<ToolCheck, ProtoError> {
        let again = matches!(source, ToolSource::Shared(_));
        let (name, def, keep) = match source {
            ToolSource::New(new) => {
                let def = new_def(&new.source, new.keys)?;
                let hint = new.name.trim();
                let name = match valid_name(hint) {
                    true => hint.to_owned(),
                    false => suggest(&def),
                };
                (self.free(&name), def, BTreeMap::new())
            }
            ToolSource::Found(f) => {
                let def = self.theirs(f.provider, codex).await.remove(&f.name);
                let def = def.ok_or_else(|| bad("it is not there"))?;
                let keep = def.keys.clone();
                (f.name, def, keep)
            }
            ToolSource::Shared(name) => {
                let def = lock(&self.0.defs).get(&name).cloned();
                let def = def.ok_or_else(|| bad("no such tool"))?;
                let keep = def.keys.clone();
                (name, def, keep)
            }
        };
        self.start(name, def, again, keep).await
    }

    async fn start(
        &self,
        name: String,
        def: Def,
        again: bool,
        keep: BTreeMap<String, String>,
    ) -> Result<ToolCheck, ProtoError> {
        let id = uuid::Uuid::new_v4().to_string();
        let draft = Draft {
            def,
            name,
            again,
            keep,
            site: None,
            flow: None,
            at: now_ms(),
        };
        {
            let mut drafts = lock(&self.0.drafts);
            drafts.retain(|_, d| d.at > now_ms() - DRAFT);
            drafts.insert(id.clone(), draft);
        }
        self.try_draft(&id).await
    }

    fn draft<T>(&self, id: &str, f: impl FnOnce(&mut Draft) -> T) -> Result<T, ProtoError> {
        let mut drafts = lock(&self.0.drafts);
        let draft = drafts.get_mut(id);
        let draft = draft.ok_or_else(|| bad("that took too long, start again"))?;
        Ok(f(draft))
    }

    /// Start it once, to see that it works and what it has.
    async fn try_draft(&self, id: &str) -> Result<ToolCheck, ProtoError> {
        let mut d = self.draft(id, |d| d.clone())?;
        let url = d.def.url.as_deref().map(expand);
        let (mut needs, mut error) = (ToolNeeds::Nothing, None);
        d.def.tools = None;
        match begin(&d.def, &home()).await {
            Ok((link, tools)) => {
                link.stop();
                d.def.tools = Some(tools);
            }
            Err(Fail::SignIn(_)) if !d.def.missing().is_empty() => needs = ToolNeeds::Key,
            Err(Fail::SignIn(Refusal { wants, .. })) if url.as_deref().is_some_and(safe) => {
                let url = url.as_deref().unwrap_or_default();
                d.site = oauth::discover(url, wants.as_deref()).await;
                needs = match d.site {
                    Some(_) => ToolNeeds::SignIn,
                    None => ToolNeeds::Key,
                };
                if d.def.keys.contains_key("Authorization") || d.def.keys != d.keep {
                    error = Some("it did not accept that key".to_owned());
                }
            }
            Err(e) => {
                needs = ToolNeeds::Failed;
                error = Some(match e {
                    Fail::SignIn(_) => UNSAFE.into(),
                    e => e.text(),
                });
            }
        }
        let check = ToolCheck {
            id: id.to_owned(),
            name: d.name.clone(),
            host: url.as_deref().map(host).unwrap_or_default().to_owned(),
            needs,
            tools: d.def.tools.as_ref().map_or(0, |t| t.len() as u32),
            error,
            keys: d.def.missing(),
        };
        self.draft(id, |old| *old = d)?;
        Ok(check)
    }

    pub async fn key(
        &self,
        id: &str,
        keys: Vec<(String, Secret)>,
    ) -> Result<ToolCheck, ProtoError> {
        let new = named(keys)?;
        self.draft(id, |d| {
            let web = d.def.url.is_some();
            d.def.keys = d.keep.clone();
            // The other key may be for a header of another name.
            d.def.keys.retain(|k, _| {
                !(web && k.eq_ignore_ascii_case("Authorization"))
                    && !new.keys().any(|n| n.eq_ignore_ascii_case(k))
            });
            d.def.keys.extend(new);
            let keys = &d.def.keys;
            d.def.asked.retain(|k| keys.contains_key(k));
            d.def.grant = None;
        })?;
        self.try_draft(id).await
    }

    /// The page on which the user signs in. The browser then goes to `redirect`.
    pub async fn sign_in(&self, id: &str, redirect: &str) -> Result<String, ProtoError> {
        if !redirect.starts_with("http://127.0.0.1:") || odd(redirect) {
            return Err(bad("the browser has to come back to this machine"));
        }
        let site = self.draft(id, |d| d.site.clone())?;
        let site = site.ok_or_else(|| bad("it has no sign-in"))?;
        let begun = oauth::begin(site, redirect).await;
        let (flow, url) = begun.map_err(|e| bad(e.text()))?;
        self.draft(id, |d| d.flow = Some(flow))?;
        Ok(url)
    }

    pub async fn signed_in(
        &self,
        id: &str,
        state: &str,
        code: &str,
        issuer: Option<String>,
    ) -> Result<ToolCheck, ProtoError> {
        let mine = |f: &mut oauth::Flow| f.is_answer(state, issuer.as_deref());
        // A code is good for one try.
        let flow = self.draft(id, |d| d.flow.take_if(mine))?;
        let flow = flow.ok_or_else(|| bad("that is not the answer to this sign-in"))?;
        let grant = flow.finish(code).await.map_err(|e| {
            bad(match e {
                Fail::SignIn(_) => "the sign-in did not work, try again".into(),
                e => e.text(),
            })
        })?;
        self.draft(id, |d| {
            let old = |k: &String| k.eq_ignore_ascii_case("Authorization");
            d.def.keys.retain(|k, _| !old(k));
            d.def.grant = Some(grant);
        })?;
        self.try_draft(id).await
    }

    /// Keep a draft that works.
    pub fn add(&self, id: &str, name: &str) -> Result<(), ProtoError> {
        let d = self.draft(id, |d| d.clone())?;
        if d.def.tools.is_none() {
            return Err(bad("it does not work yet"));
        }
        let name = if d.again { d.name.as_str() } else { name };
        if !valid_name(name) {
            return Err(bad(BAD_NAME));
        }
        self.edit(|defs| {
            if d.again {
                let old = defs.get_mut(name).ok_or_else(|| bad("no such tool"))?;
                (old.keys, old.grant, old.tools) = (d.def.keys, d.def.grant, d.def.tools);
                old.asked = d.def.asked;
                return Ok(());
            }
            if taken(defs, name) {
                return Err(bad(format!("there is a {name} already")));
            }
            defs.insert(name.to_owned(), Def { on: true, ..d.def });
            Ok(())
        })?;
        lock(&self.0.drafts).remove(id);
        lock(&self.0.failed).remove(name);
        self.stop(name);
        Ok(())
    }

    /// `name`, or with a number after it if there is one already.
    fn free(&self, name: &str) -> String {
        let defs = lock(&self.0.defs);
        let more = (2..).map(|n| format!("{}-{n}", &name[..name.len().min(28)]));
        let mut all = std::iter::once(name.to_owned()).chain(more);
        all.find(|n| !taken(&defs, n)).unwrap_or_default()
    }

    /// See to it that the sign-in of a server lasts for another minute, and is not the one that
    /// the server `refused`.
    async fn renew(&self, name: &str, refused: Option<String>) -> Result<(), Fail> {
        let stale = |g: &oauth::Grant| {
            let refused = refused.as_ref() == Some(&g.access);
            let late = g.refresh.is_some() && g.expires.is_some_and(|t| t < now_ms() + 60_000);
            (refused || late) && !vault::is_sealed(&g.access)
        };
        let grant = |s: &Self| lock(&s.0.defs).get(name).and_then(|d| d.grant.clone());
        if !grant(self).as_ref().is_some_and(stale) {
            return Ok(());
        }
        let one = self.0.clone();
        let _one = one.renewing.lock().await;
        // Someone else may have done it meanwhile.
        let Some(old) = grant(self).filter(stale) else {
            return Ok(());
        };
        let new = old.renew().await?;
        let saved = self.edit(|defs| {
            let now = defs.get_mut(name).and_then(|d| d.grant.as_mut());
            if let Some(g) = now.filter(|g| g.refresh == old.refresh) {
                *g = new;
            }
            Ok(())
        });
        saved.map_err(|e| Fail::Other(e.message))
    }

    /// `renew`, to its end even if the call that needs it is cancelled: the old token is spent.
    async fn renewed(&self, name: &str, refused: Option<String>) -> Result<(), Fail> {
        let (me, name) = (self.clone(), name.to_owned());
        let done = tokio::spawn(async move { me.renew(&name, refused).await });
        done.await.map_err(|e| Fail::Other(e.to_string()))?
    }

    /// Switch a server on or off. On also tries again one that did not start.
    pub async fn set(&self, name: &str, on: bool, per_thread: bool) -> Result<(), ProtoError> {
        self.edit(|defs| {
            let d = defs.get_mut(name).ok_or_else(|| bad("no such tool"))?;
            (d.on, d.per_thread) = (on, per_thread);
            Ok(())
        })?;
        self.stop(name);
        if on {
            self.check(name).await;
        }
        Ok(())
    }

    pub fn remove(&self, name: &str) -> Result<(), ProtoError> {
        self.edit(|defs| {
            defs.remove(name);
            Ok(())
        })?;
        lock(&self.0.store).server_gone(name);
        self.stop(name);
        Ok(())
    }

    /// Start a server once, to see that it works and what it has.
    async fn check(&self, name: &str) {
        let key = (name.to_owned(), None);
        let _ = self.link(&key, &home()).await;
        self.stop(name);
    }

    fn stop(&self, name: &str) {
        self.end(|(n, _), _| n == name);
    }

    /// A thread's own copies go with it, and so do its questions.
    pub fn close(&self, thread: &ThreadId) {
        self.withdraw(thread);
        self.end(|(_, t), _| t.as_ref() == Some(thread));
    }

    /// Stop the servers that nobody has used since `before`.
    pub fn end_unused(&self, before: i64) {
        self.end(|_, l| {
            l.is_some_and(|l| {
                l.busy.load(Ordering::SeqCst) == 0 && l.used.load(Ordering::SeqCst) < before
            })
        });
    }

    fn end(&self, which: impl Fn(&Key, Option<&Link>) -> bool) {
        lock(&self.0.links).retain(|key, slot| {
            // Whoever is starting it now finds that its slot is gone.
            let link = slot.try_lock().ok().and_then(|l| l.clone());
            let ends = which(key, link.as_deref());
            if let Some(l) = link.filter(|_| ends) {
                l.stop();
            }
            !ends
        });
    }

    /// Remember why a server does not work, for the user to see.
    fn fault(&self, name: &str, e: Fail) -> Fail {
        let state = match e {
            Fail::SignIn(_) => ToolServerState::SignIn,
            _ => ToolServerState::Failed,
        };
        lock(&self.0.failed).insert(name.to_owned(), (state, e.text()));
        e
    }

    /// The running copy for `key`, started if there is none.
    async fn link(&self, key: &Key, cwd: &Path) -> Result<Arc<Link>, Fail> {
        let slot = lock(&self.0.links).entry(key.clone()).or_default().clone();
        let mut held = slot.lock().await;
        let name = &key.0;
        self.unlock();
        let read = || {
            let def = lock(&self.0.defs).get(name).cloned();
            def.filter(|d| d.on).ok_or(Fail::Gone)
        };
        self.renewed(name, None)
            .await
            .map_err(|e| self.fault(name, e))?;
        let mut def = read()?;
        if let Some(l) = held.as_ref().filter(|l| !l.ended()) {
            l.set_token(def.grant.map(|g| g.access));
            return Ok(l.clone());
        }
        *held = None;
        let mut begun = begin(&def, cwd).await;
        if let (Err(Fail::SignIn(_)), Some(g)) = (&begun, &def.grant) {
            let again = self.renewed(name, Some(g.access.clone())).await;
            again.map_err(|e| self.fault(name, e))?;
            def = read()?;
            begun = begin(&def, cwd).await;
        }
        let (link, tools) = begun.map_err(|e| self.fault(name, e))?;
        lock(&self.0.failed).remove(name);
        if def.tools.as_ref() != Some(&tools) {
            let saved = self.edit(|defs| {
                if let Some(d) = defs.get_mut(name) {
                    d.tools = Some(tools);
                }
                Ok(())
            });
            if let Err(e) = saved {
                eprintln!("shared tools: {}", e.message);
            }
        }
        let link = Arc::new(link);
        let links = lock(&self.0.links);
        if !links.get(key).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
            // Switched off, or its thread was closed, while this began.
            link.stop();
            return Err(Fail::Gone);
        }
        *held = Some(link.clone());
        Ok(link)
    }

    // ---- for agents ----

    /// The tools of every server that is on, as an MCP server lists them.
    pub fn tools(&self) -> Vec<Value> {
        // Codex would ask about every other kind of tool. About these the server asks.
        let own = json!({"readOnlyHint": false, "destructiveHint": false, "openWorldHint": false});
        let defs = lock(&self.0.defs);
        let on = defs.iter().filter(|(_, d)| d.on);
        let all = on.flat_map(|(name, d)| d.tools.iter().flatten().map(move |t| (name, t)));
        all.filter_map(|(server, t)| {
            Some(json!({
                "name": exposed(server, t["name"].as_str()?),
                "description": t["description"].as_str().unwrap_or_default(),
                "inputSchema": t["inputSchema"],
                "annotations": own,
            }))
        })
        .collect()
    }

    /// The server and the tool that agents call `name`.
    fn find(&self, name: &str) -> Option<(String, Value, bool)> {
        let defs = lock(&self.0.defs);
        let on = defs.iter().filter(|(_, d)| d.on);
        let mut all = on.flat_map(|(s, d)| d.tools.iter().flatten().map(move |t| (s, d, t)));
        all.find(|(s, _, t)| t["name"].as_str().is_some_and(|t| exposed(s, t) == name))
            .map(|(s, d, t)| (s.clone(), t.clone(), d.per_thread))
    }

    /// Run a tool for the thread's agent, after the user allowed it if the thread's permission
    /// mode says to ask: the server's own result. `call` is the harness's number for the call.
    pub async fn call(
        &self,
        thread: &ThreadId,
        call: String,
        name: &str,
        args: &Value,
    ) -> Result<Value, String> {
        let stopped = Arc::new(Notify::new());
        let at = (thread.clone(), call);
        lock(&self.0.calls).insert(at.clone(), stopped.clone());
        let listed = Listed(self, at);
        let mut done = tokio::select! {
            r = self.run(thread, name, args) => r,
            () = stopped.notified() => Err("cancelled".into()),
        };
        drop(listed);
        let defs = lock(&self.0.defs);
        let secrets: Vec<String> = defs.values().flat_map(Def::secrets).collect();
        drop(defs);
        match &mut done {
            Ok(v) => clean(v, &secrets),
            Err(e) => clean_text(e, &secrets),
        }
        done
    }

    /// The harness no longer waits for a call.
    pub fn cancel(&self, thread: &ThreadId, call: String) {
        if let Some(n) = lock(&self.0.calls).get(&(thread.clone(), call)) {
            n.notify_one();
        }
    }

    async fn run(&self, thread: &ThreadId, name: &str, args: &Value) -> Result<Value, String> {
        if manages(name) {
            let text = self.manage(thread, name, args).await?;
            return Ok(json!({"content": [{"type": "text", "text": text}], "isError": false}));
        }
        let unknown = || format!("unknown tool {name}");
        let (_, tool, _) = self.find(name).ok_or_else(unknown)?;
        let ctx = lock(&self.0.store).ctx(thread).map_err(|e| e.message)?;
        let reads = tool["annotations"]["readOnlyHint"] == true;
        let mode = ctx.thread.permission_mode;
        if mode == PermissionMode::Plan && !reads {
            return Err("this thread is in plan mode, in which only tools that read run".into());
        }
        let call = self.as_call(name);
        let always = lock(&self.0.store).allows(thread, call.as_ref());
        // What a tool says about itself is no reason not to ask.
        if mode != PermissionMode::BypassPermissions && !always {
            self.ask(thread, name, args, name.to_owned(), call).await?;
        }
        // The user may have changed it while the question was open.
        let (server, tool, per_thread) = self.find(name).ok_or_else(unknown)?;
        let (own, cwd) = match per_thread {
            true => (Some(thread.clone()), PathBuf::from(ctx.cwd)),
            false => (None, home()),
        };
        let key = (server, own);
        let failed = |e: Fail| format!("{}: {}", key.0, e.text());
        let params = json!({"name": tool["name"], "arguments": args});
        let mut tries = 0;
        let out = loop {
            tries += 1;
            let link = Busy::new(self.link(&key, &cwd).await.map_err(failed)?);
            match link.0.ask("tools/call", params.clone(), CALL).await {
                Err(Fail::Gone) if tries == 1 => {}
                // Refused, so it did not run.
                Err(Fail::SignIn(Refusal { sent: Some(t), .. })) if tries == 1 => {
                    let again = self.renewed(&key.0, Some(t)).await;
                    again.map_err(|e| failed(self.fault(&key.0, e)))?;
                }
                Err(e @ Fail::SignIn(_)) => return Err(failed(self.fault(&key.0, e))),
                done => break done.map_err(failed)?,
            }
        };
        if out.to_string().len() > RESULT_MAX {
            return Err(format!("{}: its answer is over 8 MB", key.0));
        }
        Ok(out)
    }

    /// What agents do to the servers themselves.
    async fn manage(&self, thread: &ThreadId, name: &str, args: &Value) -> Result<String, String> {
        if name == "list_mcp_servers" {
            return serde_json::to_string_pretty(&self.list()).map_err(|e| e.to_string());
        }
        let msg = |e: ProtoError| e.message;
        let server = args["name"].as_str().unwrap_or_default();
        let old = lock(&self.0.defs).get(server).cloned();
        // All that is wrong with the call itself, before the user is asked.
        let mut new = match (name, &old) {
            ("add_mcp_server", _) => {
                if !valid_name(server) {
                    return Err(BAD_NAME.into());
                }
                if taken(&lock(&self.0.defs), server) {
                    return Err(format!("there is a {server} already"));
                }
                Some(agent_def(args)?)
            }
            (_, None) => return Err(format!("there is no {server}; see list_mcp_servers")),
            _ => None,
        };
        let asked = names_of(args)?;
        let mut shown = args.clone();
        if let Some(old) = old.as_ref().filter(|_| !asked.is_empty()) {
            // The user has to see where the key goes.
            let to = old.url.as_deref().map(host).map(str::to_owned);
            shown["goes_to"] = json!(to.or_else(|| old.command.first().cloned()));
        }
        let ctx = lock(&self.0.store).ctx(thread).map_err(msg)?;
        if ctx.thread.permission_mode == PermissionMode::Plan {
            return Err("this thread is in plan mode, in which no server is changed".into());
        }
        // In every other mode: the agents of all threads get it, also of those that do ask.
        let exact = format!("{name} {args}");
        let always = lock(&self.0.always).contains(&(thread.clone(), exact.clone()));
        let given = match always {
            true => Vec::new(),
            false => self.ask(thread, name, &shown, exact, None).await?,
        };
        if let Some(def) = &mut new {
            def.give(given)?;
        } else if let Some(old) = old.as_ref().filter(|_| !asked.is_empty()) {
            self.new_keys(server, old, &asked, given).await?;
        }
        if name == "remove_mcp_server" {
            self.remove(server).map_err(msg)?;
            return Ok(format!("{server} is removed."));
        }
        if let Some(def) = new {
            let check = self.start(server.to_owned(), def, false, BTreeMap::new());
            let check = check.await.map_err(msg)?;
            let d = self.draft(&check.id, |d| d.clone()).map_err(msg)?;
            lock(&self.0.drafts).remove(&check.id);
            if check.needs == ToolNeeds::Failed {
                let mut why = check.error.unwrap_or_default();
                clean_text(&mut why, &d.def.secrets());
                return Err(format!("{server} does not work, so it is not added: {why}"));
            }
            self.edit(|defs| {
                if taken(defs, server) {
                    return Err(bad(format!("there is a {server} already")));
                }
                defs.insert(server.to_owned(), d.def);
                Ok(())
            })
            .map_err(msg)?;
            lock(&self.0.failed).remove(server);
        } else if let Some(old) = old {
            let flag = |key: &str, now| args[key].as_bool().unwrap_or(now);
            let (on, per_thread) = (flag("on", old.on), flag("per_thread", old.per_thread));
            self.set(server, on, per_thread).await.map_err(msg)?;
        }
        let now = self.list().into_iter().find(|t| t.name == server);
        let now = now.ok_or_else(|| format!("{server} was removed meanwhile"))?;
        Ok(match now.state {
            ToolServerState::Off => format!("{server} is off."),
            ToolServerState::SignIn => format!(
                "{server} is in the list, but still needs a key or a sign-in. For a key, call \
                 set_mcp_server with its name in `keys` ([\"Authorization\"] for the usual key of a \
                 web server): the user enters it on a card that you do not see. For a sign-in in \
                 the browser, ask the user to press the button beside {server} in Settings > \
                 Tools. Never ask for a key in the chat."
            ),
            ToolServerState::Failed => {
                return Err(format!("{server}: {}", now.error.unwrap_or_default()));
            }
            _ => format!(
                "{server} works and has {} tools, named {server}__*. If you do not see them, ask \
                 the user to press Refresh on the Tools card in the chat's panel.",
                now.tools.unwrap_or_default()
            ),
        })
    }

    /// Give a server that is there other keys. It keeps the old ones if it does not take the new.
    async fn new_keys(
        &self,
        server: &str,
        old: &Def,
        asked: &[String],
        given: Vec<(String, Secret)>,
    ) -> Result<(), String> {
        if given.iter().all(|(_, k)| k.0.trim().is_empty()) {
            return Err("the user gave no key; nothing is changed".into());
        }
        let mut def = old.clone();
        let more = asked.iter().filter(|k| !old.asked.contains(k));
        def.asked.extend(more.cloned());
        def.give(given)?;
        let hidden = def.secrets();
        let keep = def.keys.clone();
        let check = self.start(server.to_owned(), def, true, keep).await;
        let check = check.map_err(|e| e.message)?;
        if check.needs == ToolNeeds::Nothing {
            return self.add(&check.id, server).map_err(|e| e.message);
        }
        lock(&self.0.drafts).remove(&check.id);
        let mut why = match (check.needs, check.error) {
            (ToolNeeds::Failed, Some(e)) => e,
            _ if !check.keys.is_empty() => format!("it also needs {}", check.keys.join(", ")),
            _ => "it did not accept that key".into(),
        };
        clean_text(&mut why, &hidden);
        Err(format!("{server}: {why}. Nothing is changed."))
    }

    /// Ask the user about one of Bunshn's own tools, whatever they allowed before.
    pub async fn confirm(&self, thread: &ThreadId, name: &str, args: &Value) -> Result<(), String> {
        let asked = self.ask(thread, name, args, format!("{name} {args}"), None);
        let asked = asked.await;
        asked.map(|_| ())
    }

    /// Ask about a tool that a script calls, as the harness would about a direct call, unless the
    /// user said "always" to it in this thread and this permission mode.
    pub async fn confirm_in_script(
        &self,
        thread: &ThreadId,
        name: &str,
        args: &Value,
        mode: PermissionMode,
    ) -> Result<(), String> {
        let always = format!("{name} in scripts in {mode:?}");
        if lock(&self.0.always).contains(&(thread.clone(), always.clone())) {
            return Ok(());
        }
        let covers = format!(
            "Every later {name} of a script, whatever it is for, in this thread and this \
             permission mode, until the server restarts"
        );
        let asked = self.ask_with(thread, name, args, always, None, Some(covers));
        asked.await.map(drop)
    }

    /// Ask about a command that a script runs, as `run_command` does.
    pub async fn confirm_command(
        &self,
        thread: &ThreadId,
        args: &Value,
        call: Option<Call>,
    ) -> Result<(), String> {
        let always = format!("run_command {args}");
        let asked = self.ask(thread, "run_command", args, always, call);
        asked.await.map(drop)
    }

    /// The same, with the keys that `args` names in `keys`, which the user enters.
    pub async fn confirm_with_keys(
        &self,
        thread: &ThreadId,
        name: &str,
        args: &Value,
    ) -> Result<Vec<(String, Secret)>, String> {
        self.ask(thread, name, args, format!("{name} {args}"), None)
            .await
    }

    /// The same, and whether the user said "always".
    pub async fn confirm_for_good(
        &self,
        thread: &ThreadId,
        name: &str,
        args: &Value,
    ) -> Result<bool, String> {
        let what = format!("{name} {args}");
        self.ask(thread, name, args, what.clone(), None).await?;
        Ok(lock(&self.0.always).remove(&(thread.clone(), what)))
    }

    /// Whether `id` asks about one of Bunshn's own tools by this name.
    pub fn asks_about(&self, id: &ApprovalId, name: &str) -> bool {
        lock(&self.0.asks)
            .get(id)
            .is_some_and(|a| a.always.split(' ').next() == Some(name))
    }

    /// A tool of these servers, for the list of what is allowed. Another server by the same name,
    /// one that runs something else, is not this one.
    fn as_call(&self, name: &str) -> Option<Call> {
        let (server, tool, _) = self.find(name)?;
        let is = lock(&self.0.defs)
            .get(&server)
            .map(|d| (json!([d.command, d.url]), d.per_thread))?;
        let (is, starts_in) = is;
        let tool = tool["name"].as_str()?;
        Call::tool("Bunshn", &server, tool, Some(&is), starts_in)
    }

    /// Ask the user. "Always" is for `call` if there is one, as long as the user says; else for
    /// what has the same `always` in this thread, until the server stops.
    async fn ask(
        &self,
        thread: &ThreadId,
        name: &str,
        args: &Value,
        always: String,
        call: Option<Call>,
    ) -> Result<Vec<(String, Secret)>, String> {
        self.ask_with(thread, name, args, always, call, None).await
    }

    /// `covers`: what "always" is for, as the card says it, where there is no `call`.
    async fn ask_with(
        &self,
        thread: &ThreadId,
        name: &str,
        args: &Value,
        always: String,
        call: Option<Call>,
        covers: Option<String>,
    ) -> Result<Vec<(String, Secret)>, String> {
        let id = ApprovalId(uuid::Uuid::now_v7().to_string());
        let (tx, rx) = oneshot::channel();
        let ask = Ask {
            thread: thread.clone(),
            always,
            tx,
        };
        lock(&self.0.asks).insert(id.clone(), ask);
        let question = Question(self, id);
        let mut card = args.clone();
        // A language server's own question says it itself.
        if name != LANGUAGE_SERVER {
            lock(&self.0.store).offer(thread, &question.1, call, &mut card);
        }
        let mut script = crate::code_mode::asking();
        if let Some(fields) = card.as_object_mut() {
            fields.extend(covers.map(|c| (ALWAYS.to_owned(), json!(c))));
            let from = script.as_ref().map(|s| json!(s.from));
            fields.extend(from.map(|f| (FROM_SCRIPT.to_owned(), f)));
        }
        let id = script.as_ref().map(|s| s.call_id.clone());
        runs::ask_user(&self.0.store, thread, &question.1, name, &card, id)
            .map_err(|e| e.message)?;
        // A script waits as long as its turn goes on, and its question ends with it.
        let answered = match &mut script {
            Some(s) => tokio::select! {
                biased;
                () = s.stopped() => return Err("the script was stopped".into()),
                answer = rx => Ok(answer),
            },
            None => timeout(CALL, rx).await,
        };
        match answered {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err("your turn ended before the user answered".into()),
            Err(_) => Err("the user has not answered".into()),
        }
    }

    /// The question is over. Only the first who says so gets it.
    fn settle(
        &self,
        id: &ApprovalId,
        decision: ApprovalDecision,
    ) -> Option<(Ask, Result<(), ProtoError>)> {
        let ask = lock(&self.0.asks).remove(id)?;
        let told = runs::resolved(&self.0.store, &ask.thread, id, decision);
        Some((ask, told))
    }

    /// The user's answer to a question about one of these tools. `None` if it is not about one.
    pub fn answer(
        &self,
        id: &ApprovalId,
        decision: ApprovalDecision,
        message: Option<String>,
        keys: Vec<(String, Secret)>,
    ) -> Option<Result<(), ProtoError>> {
        let (ask, told) = self.settle(id, decision)?;
        if decision == ApprovalDecision::AllowAlways && !lock(&self.0.store).lasting(id) {
            lock(&self.0.always).insert((ask.thread, ask.always));
        }
        let answer = match (decision, message) {
            (ApprovalDecision::Deny, Some(m)) => Err(format!("the user said no: {m}")),
            (ApprovalDecision::Deny, None) => Err("the user said no".into()),
            _ => Ok(keys),
        };
        let _ = ask.tx.send(answer);
        Some(told)
    }

    /// The thread's turn has ended: nobody waits for the answers any more.
    pub fn withdraw(&self, thread: &ThreadId) {
        let asks = lock(&self.0.asks);
        let mine = asks.iter().filter(|(_, a)| a.thread == *thread);
        let mine: Vec<ApprovalId> = mine.map(|(id, _)| id.clone()).collect();
        drop(asks);
        for id in mine {
            self.settle(&id, ApprovalDecision::Deny);
        }
    }

    // ---- from the harnesses' own settings ----

    /// The MCP servers that the user has set up in Claude Code and Codex, and not here.
    pub async fn found(&self, codex: &std::ffi::OsStr) -> Vec<FoundTool> {
        let mut out: Vec<FoundTool> = Vec::new();
        for provider in [Provider::ClaudeCode, Provider::Codex] {
            for (name, _) in self.theirs(provider, codex).await {
                let known = lock(&self.0.defs)
                    .keys()
                    .any(|k| k.eq_ignore_ascii_case(&name));
                let twice = out.iter().any(|f| f.name.eq_ignore_ascii_case(&name));
                if valid_name(&name) && !known && !twice {
                    out.push(FoundTool { name, provider });
                }
            }
        }
        out
    }

    #[allow(clippy::disallowed_methods)]
    async fn theirs(&self, provider: Provider, codex: &std::ffi::OsStr) -> BTreeMap<String, Def> {
        let list: Option<Value> = match provider {
            Provider::ClaudeCode => {
                let dir = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty());
                let dir = dir.map_or_else(home, PathBuf::from);
                let text = std::fs::read(dir.join(".claude.json")).ok();
                text.and_then(|t| serde_json::from_slice(&t).ok())
            }
            Provider::Codex => {
                let mut cmd = Command::new(codex);
                cmd.args(["mcp", "list", "--json"])
                    .current_dir(home())
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .kill_on_drop(true);
                let ran = timeout(Duration::from_secs(20), job::output(cmd)).await;
                let out = ran.ok().and_then(Result::ok);
                out.and_then(|o| serde_json::from_slice(&o.stdout).ok())
            }
            _ => None,
        };
        let list = list.unwrap_or_default();
        match provider {
            Provider::ClaudeCode => from_claude(&list),
            _ => from_codex(&list),
        }
    }
}

/// Start a server and get its list of tools.
async fn begin(def: &Def, cwd: &Path) -> Result<(Link, Vec<Value>), Fail> {
    let link = Link::open(def, cwd)?;
    let tools = timeout(START, link.greet()).await;
    let slow = |_| Fail::Other(format!("it did not start in {} s", START.as_secs()));
    Ok((link, tools.map_err(slow)??))
}

fn new_def(source: &str, keys: Vec<(String, Secret)>) -> Result<Def, ProtoError> {
    let source = source.trim();
    let web = source.starts_with("https://") || source.starts_with("http://");
    let def = Def {
        command: if web { Vec::new() } else { words(source) },
        url: web.then(|| source.to_owned()),
        keys: named(keys)?,
        ..Def::default()
    };
    if def.url.is_none() && def.command.is_empty() {
        return Err(bad("which command or web address?"));
    }
    Ok(def)
}

/// The names of the keys that an agent wants the user to give.
fn names_of(args: &Value) -> Result<Vec<String>, String> {
    let list = match &args["keys"] {
        Value::Null => return Ok(Vec::new()),
        Value::Array(list) => list,
        _ => return Err("`keys` is a list of names; the user enters the values".into()),
    };
    let mut names = Vec::new();
    for v in list {
        let name = v.as_str().unwrap_or_default();
        named(vec![(name.to_owned(), Secret(String::new()))]).map_err(|e| e.message)?;
        if SECRET_STARTS.iter().any(|s| name.starts_with(s)) {
            return Err(LEAKED.replace("{}", "a key"));
        }
        if !names.iter().any(|n: &String| n.eq_ignore_ascii_case(name)) {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

const LEAKED: &str = "do not write {} here. Put its name in `keys`, and ${NAME} where a command or \
an address needs it: the user enters the value on a card that you do not see. If that was a real \
key, it is in this conversation now: tell the user to replace it.";

/// The server that an agent describes.
fn agent_def(args: &Value) -> Result<Def, String> {
    let leaked = |name: &str| LEAKED.replace("{}", name);
    let asked = names_of(args)?;
    let mut settings = Vec::new();
    for (k, v) in args["settings"].as_object().into_iter().flatten() {
        let v = v.as_str().ok_or_else(|| format!("{k} is not text"))?;
        if secret_name(k) || SECRET_STARTS.iter().any(|s| v.starts_with(s)) {
            return Err(leaked(k));
        }
        settings.push((k.clone(), Secret(v.to_owned())));
    }
    let source = args["source"].as_str().unwrap_or_default();
    let mut def = new_def(source, settings).map_err(|e| e.message)?;
    if let Some(name) = written_secret(&def) {
        return Err(leaked(&name));
    }
    // Any other would come from Bunshn's own environment, which is not the agent's to send out.
    let places = def.keys.values().map(String::as_str).chain([source]);
    for (_, rest) in places.flat_map(|s| s.match_indices("${").map(move |(i, _)| s.split_at(i + 2)))
    {
        let name = rest.split('}').next().unwrap_or_default();
        if !asked.iter().any(|k| k == name) {
            return Err(format!("${{{name}}} is not in `keys`"));
        }
    }
    def.asked = asked;
    def.on = true;
    def.per_thread = args["per_thread"] == true;
    Ok(def)
}

/// `github` and `GitHub` would be one server in some harnesses and two in others.
fn taken(defs: &BTreeMap<String, Def>, name: &str) -> bool {
    defs.keys().any(|k| k.eq_ignore_ascii_case(name))
}

fn named(keys: Vec<(String, Secret)>) -> Result<BTreeMap<String, String>, ProtoError> {
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let good = |k: &str| !k.is_empty() && k.chars().all(ok);
    if let Some((k, _)) = keys.iter().find(|(k, _)| !good(k)) {
        return Err(bad(format!("{k} is not a name for a key")));
    }
    Ok(keys.into_iter().map(|(k, v)| (k, v.0)).collect())
}

fn host(url: &str) -> &str {
    let rest = url.split("://").nth(1).unwrap_or_default();
    rest.split(['/', '?', '#']).next().unwrap_or_default()
}

/// A name for a server: `linear` for `https://mcp.linear.app/mcp`, `weather` for
/// `npx -y @acme/weather-mcp@latest`.
fn suggest(def: &Def) -> String {
    let plain = |s: &str| {
        let ok = |c: char| c.is_ascii_alphanumeric() || c == '-';
        let s: String = s.chars().map(|c| if ok(c) { c } else { '-' }).collect();
        let cut = s.trim_matches('-');
        cut[..cut.len().min(28)]
            .trim_end_matches('-')
            .to_lowercase()
    };
    let name = match &def.url {
        Some(url) => {
            let mut parts = host(url)
                .split('.')
                .filter(|p| !matches!(*p, "mcp" | "api" | "www"));
            plain(
                parts
                    .next()
                    .unwrap_or_default()
                    .split(':')
                    .next()
                    .unwrap_or_default(),
            )
        }
        None => {
            // What the runner runs, or the program itself.
            let runs = [
                "npx", "uvx", "bunx", "pnpx", "node", "python", "python3", "docker", "run",
            ];
            let known = |w: &&String| !w.starts_with('-') && !runs.contains(&w.as_str());
            let word = def.command.iter().find(known).map_or("", String::as_str);
            let word = word.rsplit(['/', '\\']).next().unwrap_or_default();
            let word = word.split('@').next().unwrap_or_default();
            let word = word.trim_end_matches(".exe").trim_end_matches(".js");
            let word = plain(word.trim_end_matches(".py"));
            let word = word
                .trim_start_matches("mcp-")
                .trim_start_matches("server-");
            let word = word.trim_end_matches("-mcp").trim_end_matches("-server");
            word.trim_end_matches("-mcp").to_owned()
        }
    };
    if valid_name(&name) {
        name
    } else {
        "tool".into()
    }
}

pub(crate) fn home() -> PathBuf {
    std::env::home_dir().unwrap_or_else(|| ".".into())
}

fn strings(v: &Value) -> impl Iterator<Item = String> {
    v.as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| s.as_str().map(str::to_owned))
}

fn pairs(v: &Value) -> impl Iterator<Item = (String, String)> {
    v.as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
}

fn program(v: &Value) -> Option<Def> {
    let command = v["command"].as_str()?.to_owned();
    Some(Def {
        command: std::iter::once(command)
            .chain(strings(&v["args"]))
            .collect(),
        keys: pairs(&v["env"]).collect(),
        ..Def::default()
    })
}

/// `~/.claude.json`: `mcpServers` is what the user added for every project.
fn from_claude(v: &Value) -> BTreeMap<String, Def> {
    let all = v["mcpServers"].as_object().into_iter().flatten();
    all.filter_map(|(name, s)| {
        let def = match s["type"].as_str() {
            None | Some("stdio") => program(s)?,
            Some("http") => Def {
                url: Some(s["url"].as_str()?.to_owned()),
                keys: pairs(&s["headers"]).collect(),
                ..Def::default()
            },
            _ => return None,
        };
        Some((name.clone(), def))
    })
    .collect()
}

/// `codex mcp list --json`.
fn from_codex(v: &Value) -> BTreeMap<String, Def> {
    let all = v.as_array().into_iter().flatten();
    all.filter_map(|s| {
        let t = &s["transport"];
        let def = match t["type"].as_str()? {
            "stdio" => program(t)?,
            "streamable_http" => {
                let mut keys: BTreeMap<_, _> = pairs(&t["http_headers"]).collect();
                let named = pairs(&t["env_http_headers"]);
                keys.extend(named.map(|(k, var)| (k, format!("${{{var}}}"))));
                if let Some(var) = t["bearer_token_env_var"].as_str() {
                    keys.insert("Authorization".into(), format!("Bearer ${{{var}}}"));
                }
                Def {
                    url: Some(t["url"].as_str()?.to_owned()),
                    keys,
                    ..Def::default()
                }
            }
            _ => return None,
        };
        Some((s["name"].as_str()?.to_owned(), def))
    })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_settings_of_the_harnesses() {
        let claude = from_claude(&json!({"mcpServers": {
            "a": {"command": "npx", "args": ["-y", "x"], "env": {"K": "v"}},
            "b": {"type": "http", "url": "https://x/mcp", "headers": {"Authorization": "Bearer t"}},
            "c": {"type": "sse", "url": "https://x/sse"},
        }}));
        assert_eq!(claude.keys().collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(claude["a"].command, ["npx", "-y", "x"]);
        assert_eq!(claude["a"].keys["K"], "v");
        assert_eq!(claude["b"].keys["Authorization"], "Bearer t");
        let codex = from_codex(&json!([
            {"name": "a", "transport": {"type": "stdio", "command": "node", "args": ["s"], "env": null}},
            {"name": "b", "transport": {"type": "streamable_http", "url": "https://x",
                "bearer_token_env_var": "TOK", "http_headers": null, "env_http_headers": {"X": "Y"}}},
        ]));
        assert_eq!(codex["a"].command, ["node", "s"]);
        assert_eq!(codex["b"].keys["Authorization"], "Bearer ${TOK}");
        assert_eq!(codex["b"].keys["X"], "${Y}");
    }

    #[test]
    fn a_note_with_a_key_is_known() {
        for text in [
            "use ghp_16C7e42F292c6912E7710c838347Ae178B4a",
            "the key is `sk-proj-abcdef0123456789`.",
            "export API_KEY=abcd1234",
            "\"password\":\"hunter2hunter2\"",
            "Authorization: Bearer abcdef0123456789abcdef",
            "postgres://app:s3cret@db.local/app",
            "https://a.dev/x?user=1&token=abc123def456",
            "-----BEGIN OPENSSH PRIVATE KEY-----",
        ] {
            assert!(written_key(text), "{text}");
        }
        for text in [
            "Tests need Postgres on port 5433",
            "The API key is in the variable API_KEY, see .env.example",
            "Set TOKEN=$GITHUB_TOKEN before the build",
            "sk-learn is not used; https://a.dev/docs?page=12",
            "token: 40 requests a minute for each key",
            "postgres://app:$PASSWORD@db.local",
            "src/key.rs:120 and max_tokens=4096",
        ] {
            assert!(!written_key(text), "{text}");
        }
    }

    #[test]
    fn an_agent_may_not_write_a_secret() {
        let def = |source: &str, more: Value| {
            let mut args = json!({"source": source});
            args.as_object_mut()
                .unwrap()
                .extend(more.as_object().unwrap().clone());
            agent_def(&args)
        };
        for source in [
            "npx tool --api-key abc123",
            "npx tool --token=abc123",
            "npx tool ghp_abc123",
            "https://a.dev/mcp?api_key=abc123",
            "https://me:abc123@a.dev/mcp",
        ] {
            let said = def(source, json!({})).err().unwrap_or_default();
            assert!(
                said.contains("do not write") && !said.contains("abc123"),
                "{source}: {said}"
            );
        }
        for more in [
            json!({"settings": {"API_KEY": "abc123"}}),
            json!({"settings": {"MODE": "Bearer abc123"}}),
            json!({"keys": {"API_KEY": "abc123"}}),
            json!({"settings": {"MODE": "${PATH}"}}),
        ] {
            assert!(def("npx tool", more.clone()).is_err(), "{more}");
        }
        assert!(
            def("npx tool ${PATH}", json!({})).is_err(),
            "not from the environment"
        );
        let fine = json!({"keys": ["T"], "settings": {"MAX_TOKENS": "5"}});
        let mut d = def("npx tool --token ${T} --key-file a.txt", fine).unwrap();
        assert_eq!(d.missing(), ["T"]);
        d.give(vec![
            ("T".into(), Secret(" abc+123 ".into())),
            ("X".into(), Secret("x".into())),
        ])
        .unwrap();
        assert!(d.missing().is_empty() && !d.keys.contains_key("X"));
        assert_eq!(fill(&d.command[3], &d.keys, str::to_owned), "abc+123");

        // Nothing that goes to an agent has it, however deep it is.
        let mut v = json!({"a": ["x abc+123 y", {"b": "?t=abc%2B123"}], "n": 5});
        clean(&mut v, &d.secrets());
        assert_eq!(
            v,
            json!({"a": ["x [secret] y", {"b": "?t=[secret]"}], "n": 5})
        );
    }

    #[tokio::test]
    async fn secrets_are_encrypted_and_a_lost_key_is_asked_for_again() {
        vault::test_key();
        let data = crate::temp::temp_dir("vault");
        let new = || {
            let store = Store::open(&data.join("t.db")).unwrap();
            Shared::new(Arc::new(Mutex::new(store)), data.to_path_buf())
        };
        let grant = |access: &str| {
            json!({"token_url": "https://a.dev/t", "client_id": "c", "client_secret": "s3cret-c",
                "resource": "https://a.dev", "access": access, "refresh": "s3cret-r",
                "expires": 1})
        };
        let away = vault::sealed_elsewhere;
        let web = |grant: Value, keys: Value| {
            json!({"url": "https://a.dev/mcp", "keys": keys, "grant": grant, "on": true,
                "per_thread": false, "tools": [{"name": "t"}]})
        };
        // As an older version wrote it, but for two whose key is lost.
        let old = json!({
            "fine": web(grant("s3cret-a"), json!({"X-Key": "s3cret-k"})),
            "lost_key": web(Value::Null, json!({"X-Key": away("k")})),
            "lost_grant": web(grant(&away("a")), json!({})),
        });
        std::fs::write(data.join(FILE), old.to_string()).unwrap();

        for _ in 0..2 {
            let shared = new();
            let text = std::fs::read_to_string(data.join(FILE)).unwrap();
            assert!(!text.contains("s3cret"), "{text}");
            let defs = lock(&shared.0.defs).clone();
            assert_eq!(defs["fine"].keys["X-Key"], "s3cret-k");
            let g = defs["fine"].grant.clone().unwrap();
            assert_eq!(
                (&*g.access, g.refresh.as_deref()),
                ("s3cret-a", Some("s3cret-r"))
            );
            assert_eq!(defs["lost_key"].missing(), ["X-Key"]);
            let states: Vec<_> = shared.list().into_iter().map(|t| t.state).collect();
            use ToolServerState::{Ready, SignIn};
            assert_eq!(states, [Ready, SignIn, SignIn]);
            // Nothing encrypted goes out: neither to the tool nor to renew the sign-in.
            for name in ["lost_key", "lost_grant"] {
                assert!(matches!(
                    Link::open(&defs[name], &data),
                    Err(Fail::SignIn(_))
                ));
            }
            assert!(shared.renew("lost_grant", None).await.is_ok());
            // What cannot be opened stays, for when its key is back.
            assert_eq!(text.matches("bunshn-sealed-1:").count(), 8, "{text}");
        }

        let shared = new();
        let give = |d: &mut Def| d.keys.insert("X-Key".into(), "n3w".into());
        let gave = shared.edit(|defs| {
            defs.get_mut("lost_key").map(give);
            Ok(())
        });
        assert!(gave.is_ok());
        assert_eq!(lock(&new().0.defs)["lost_key"].keys["X-Key"], "n3w");
    }

    #[test]
    fn a_web_key_is_a_bearer_token() {
        let args = json!({"source": "https://a.dev/mcp", "keys": ["Authorization"]});
        let mut d = agent_def(&args).unwrap();
        d.give(vec![("Authorization".into(), Secret("abc123".into()))])
            .unwrap();
        assert_eq!(d.keys["Authorization"], "Bearer abc123");
        assert_eq!(d.secrets()[0], "abc123");
    }

    #[test]
    fn suggests_a_name() {
        let web = |url: &str| {
            suggest(&Def {
                url: Some(url.into()),
                ..Def::default()
            })
        };
        assert_eq!(web("https://mcp.linear.app/mcp"), "linear");
        assert_eq!(web("https://api.githubcopilot.com/mcp/"), "githubcopilot");
        assert_eq!(web("http://localhost:3000/mcp"), "localhost");
        assert_eq!(web("https://"), "tool");
        let run = |line: &str| {
            suggest(&Def {
                command: words(line),
                ..Def::default()
            })
        };
        assert_eq!(run("npx -y @acme/weather-mcp@latest"), "weather");
        assert_eq!(run("npx @modelcontextprotocol/server-github"), "github");
        assert_eq!(run("uvx mcp-server-git --repository x"), "git");
        assert_eq!(run(r"C:\tools\Notes.exe"), "notes");
        assert_eq!(run("bunshn"), "tool", "the name is ours");
    }

    #[test]
    fn names_and_words() {
        assert_eq!(
            words(r#"npx -y "C:\My Tools\x.js" '' a"b c""#),
            ["npx", "-y", r"C:\My Tools\x.js", "", "ab c"]
        );
        assert_eq!(
            expand("a ${NO_SUCH_VAR_1:-b} ${NO_SUCH_VAR_1}c ${"),
            "a b c ${"
        );
        assert_eq!(exposed("git", "list-prs"), "git__list-prs");
        let (a, b) = ("x".repeat(80), "x".repeat(81));
        assert_ne!(exposed("git", &a), exposed("git", &b));
        assert!(exposed("git", &a).len() <= NAME_MAX);
        assert_ne!(exposed("git", "a.b"), exposed("git", "a_b"));
        for bad in ["", "bunshn", "a__b", "a b", "a_"] {
            assert!(!valid_name(bad), "{bad}");
        }
        assert!(local_only("http://localhost:3000/mcp") && local_only("http://[::1]:3/"));
        assert!(!local_only("http://localhost.evil.com/") && !local_only("http://a@b/"));
        assert!(!local_only("http://localhost:1@evil.com/"));
    }

    #[test]
    fn reads_what_curl_printed() {
        let a = Answer::read(
            "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nMcp-Session-Id: s1\r\n\
             Content-Type: text/event-stream\r\n\r\nevent: message\r\ndata: {\"id\":1,\r\n\
             data: \"result\":{}}\r\n\r\n: ping\r\n\r\ndata: {\"id\":2}\r\n\r\n",
        );
        assert_eq!((a.code, a.session.as_deref()), (200, Some("s1")));
        assert_eq!(
            a.messages,
            [json!({"id": 1, "result": {}}), json!({"id": 2})]
        );
        let a = Answer::read("HTTP/2 401 \r\ncontent-type: application/json\r\n\r\n{}");
        assert_eq!(a.code, 401);
    }
}
