//! Language servers for agents (the MCP `lsp_*` tools) and the desktop's Files viewer: one
//! server per (workspace, language), started on first use and shut down after [`IDLE`] without
//! use (at most [`MAX_SERVERS`] at once, least recently used goes first).
//!
//! Agents write files straight to disk, so every ask re-reads the file: it is opened once, then
//! re-sent in full (and "saved", which starts rust-analyzer's `cargo check`) whenever it changed.
//! Diagnostics count as settled once the file has a fresh publish, no work-done progress is
//! running, and nothing arrived for [`QUIET`].
//!
//! LSP positions are UTF-16; callers here use 0-based lines and char columns.

use std::{
    collections::{HashMap, HashSet},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use bunshn_client::words::LANGUAGE_SERVER;
use bunshn_protocol::{
    LANGUAGE_SERVERS_OFF, LspDiagnostic, PermissionMode, ProtoError, Severity, ThreadId,
};
use serde_json::{Value, json};
use tokio::process::Command;

use crate::acp::{AcpProcess, Incoming};
use crate::store::lock;

pub const IDLE: Duration = Duration::from_secs(600);
const MAX_SERVERS: usize = 4;
const INIT_TIMEOUT: Duration = Duration::from_secs(60);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const QUIET: Duration = Duration::from_millis(800);
const FILE_MAX: u64 = 4 << 20;

/// A language and the server for it.
pub struct Lang {
    /// Also the override variable: `BUNSHN_LSP_RUST`, `BUNSHN_LSP_TYPESCRIPT`, ...
    pub key: &'static str,
    pub exts: &'static [&'static str],
    /// Executable names tried on `PATH`, in order.
    names: &'static [&'static str],
    args: &'static [&'static str],
}

pub const LANGS: [Lang; 5] = [
    Lang {
        key: "rust",
        exts: &["rs"],
        names: &["rust-analyzer.exe", "rust-analyzer"],
        args: &[],
    },
    Lang {
        key: "typescript",
        exts: &["ts", "tsx", "js", "jsx", "mjs", "cjs", "mts", "cts"],
        names: &[
            "typescript-language-server.cmd",
            "typescript-language-server",
        ],
        args: &["--stdio"],
    },
    Lang {
        key: "python",
        exts: &["py", "pyi"],
        names: &[
            "pyright-langserver.cmd",
            "pyright-langserver.exe",
            "pyright-langserver",
        ],
        args: &["--stdio"],
    },
    Lang {
        key: "go",
        exts: &["go"],
        names: &["gopls.exe", "gopls"],
        args: &[],
    },
    Lang {
        key: "c",
        exts: &["c", "h", "cc", "cpp", "cxx", "hpp", "hh", "hxx"],
        names: &["clangd.exe", "clangd"],
        args: &[],
    },
];

fn ext_of(path: &Path) -> String {
    path.extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn lang_of(path: &Path) -> Option<&'static Lang> {
    let ext = ext_of(path);
    LANGS.iter().find(|l| l.exts.contains(&ext.as_str()))
}

/// LSP `languageId` for a file.
fn language_id(path: &Path) -> &'static str {
    match ext_of(path).as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "typescriptreact",
        "js" | "mjs" | "cjs" => "javascript",
        "jsx" => "javascriptreact",
        "py" | "pyi" => "python",
        "go" => "go",
        "c" | "h" => "c",
        _ => "cpp",
    }
}

// ---- paths and positions -----------------------------------------------------------------

/// Comparable form of a path: forward slashes, and lower case on Windows.
fn norm(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    if cfg!(windows) { s.to_lowercase() } else { s }
}

pub fn path_uri(p: &Path) -> String {
    let s = p.to_string_lossy().replace('\\', "/");
    let s = if s.starts_with('/') {
        s
    } else {
        format!("/{s}")
    };
    let mut out = String::from("file://");
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

pub fn uri_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let (b, mut bytes, mut i) = (rest.as_bytes(), Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%')
            .then(|| rest.get(i + 1..i + 3))
            .flatten()
            .and_then(|h| u8::from_str_radix(h, 16).ok());
        match hex {
            Some(v) => {
                bytes.push(v);
                i += 3;
            }
            None => {
                bytes.push(b[i]);
                i += 1;
            }
        }
    }
    let s = String::from_utf8_lossy(&bytes).into_owned();
    if cfg!(windows) {
        // `/C:/x` -> `C:\x`
        let s = match s.as_bytes() {
            [b'/', _, b':', ..] => &s[1..],
            _ => &s,
        };
        return Some(PathBuf::from(s.replace('/', "\\")));
    }
    Some(PathBuf::from(s))
}

/// `abs` relative to `root` with forward slashes, or `abs` itself when outside it.
pub(crate) fn rel_of(root: &Path, abs: &Path) -> String {
    let (r, a) = (norm(root), norm(abs));
    let full = abs.to_string_lossy().replace('\\', "/");
    match a.strip_prefix(&r).and_then(|t| t.strip_prefix('/')) {
        Some(tail) if full.len() == a.len() => full[full.len() - tail.len()..].to_owned(),
        _ => full,
    }
}

/// UTF-16 offset of char column `col` on `line`.
fn to_utf16(text: &str, line: u32, col: u32) -> u32 {
    text.lines().nth(line as usize).map_or(col, |l| {
        l.chars()
            .take(col as usize)
            .map(|c| c.len_utf16() as u32)
            .sum()
    })
}

/// Char column of UTF-16 offset `u` on `line`.
fn from_utf16(text: &str, line: u32, u: u32) -> u32 {
    let Some(l) = text.lines().nth(line as usize) else {
        return u;
    };
    let mut acc = 0;
    let mut n = 0;
    for c in l.chars() {
        if acc >= u {
            break;
        }
        acc += c.len_utf16() as u32;
        n += 1;
    }
    n
}

fn pos(v: &Value) -> (u32, u32) {
    (
        v["line"].as_u64().unwrap_or(0) as u32,
        v["character"].as_u64().unwrap_or(0) as u32,
    )
}

fn read_text(abs: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(abs).map_err(|e| format!("{}: {e}", abs.display()))?;
    if meta.len() > FILE_MAX {
        return Err(format!("{} is too large", abs.display()));
    }
    let bytes = std::fs::read(abs).map_err(|e| format!("{}: {e}", abs.display()))?;
    String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", abs.display()))
}

// ---- results -----------------------------------------------------------------------------

/// A place in a file: 0-based line and char column, the path relative to the workspace when
/// inside it, and the line's text.
#[derive(Debug, Clone)]
pub struct Location {
    pub path: String,
    pub line: u32,
    pub column: u32,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct Symbol {
    pub name: String,
    pub kind: &'static str,
    pub detail: Option<String>,
    pub path: String,
    pub line: u32,
    pub depth: u32,
}

fn severity(v: &Value) -> Severity {
    match v.as_u64() {
        Some(2) => Severity::Warning,
        Some(3) => Severity::Info,
        Some(4) => Severity::Hint,
        _ => Severity::Error,
    }
}

fn diagnostic(d: &Value, text: &str) -> LspDiagnostic {
    let (l0, c0) = pos(&d["range"]["start"]);
    let (l1, c1) = pos(&d["range"]["end"]);
    LspDiagnostic {
        line: l0,
        column: from_utf16(text, l0, c0),
        end_line: l1,
        end_column: from_utf16(text, l1, c1),
        severity: severity(&d["severity"]),
        message: d["message"].as_str().unwrap_or("").to_owned(),
        source: d["source"].as_str().map(str::to_owned),
        code: match &d["code"] {
            Value::String(s) => Some(s.clone()),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        },
    }
}

/// Hover contents as markdown: `MarkupContent`, a `MarkedString`, or a list of them.
fn hover_text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a.iter().map(hover_text).collect::<Vec<_>>().join("\n\n"),
        Value::Object(o) => match (o.get("language"), o.get("value")) {
            (Some(lang), Some(val)) => format!(
                "```{}\n{}\n```",
                lang.as_str().unwrap_or(""),
                val.as_str().unwrap_or("")
            ),
            (_, Some(val)) => val.as_str().unwrap_or("").to_owned(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

pub fn symbol_kind(k: u64) -> &'static str {
    const KINDS: [&str; 26] = [
        "file",
        "module",
        "namespace",
        "package",
        "class",
        "method",
        "property",
        "field",
        "constructor",
        "enum",
        "interface",
        "function",
        "variable",
        "constant",
        "string",
        "number",
        "boolean",
        "array",
        "object",
        "key",
        "null",
        "enum_member",
        "struct",
        "event",
        "operator",
        "type_parameter",
    ];
    KINDS
        .get((k as usize).wrapping_sub(1))
        .copied()
        .unwrap_or("symbol")
}

// ---- one server --------------------------------------------------------------------------

/// A file's latest diagnostics: publish generation, path, raw LSP diagnostics.
type Published = (u64, PathBuf, Vec<Value>);

#[derive(Default)]
struct Shared {
    /// Latest diagnostics per file (`norm` path), with the publish generation.
    diags: Mutex<HashMap<String, Published>>,
    generation: AtomicU64,
    /// Work-done progress tokens that began and have not ended.
    busy: Mutex<HashSet<String>>,
    last_event: Mutex<Option<Instant>>,
}

impl Shared {
    fn touch(&self) {
        *lock(&self.last_event) = Some(Instant::now());
    }

    fn quiet(&self) -> bool {
        lock(&self.busy).is_empty() && lock(&self.last_event).is_none_or(|t| t.elapsed() >= QUIET)
    }
}

struct Doc {
    version: i64,
    text: String,
}

struct Client {
    proc: Arc<AcpProcess>,
    root: PathBuf,
    shared: Arc<Shared>,
    docs: tokio::sync::Mutex<HashMap<String, Doc>>,
    last_used: Mutex<Instant>,
}

impl Client {
    #[allow(clippy::disallowed_methods)]
    async fn start(bin: OsString, lang: &Lang, root: &Path) -> Result<Arc<Self>, String> {
        let shared = Arc::new(Shared::default());
        let me: Arc<OnceLock<Weak<AcpProcess>>> = Arc::default();
        let root_uri = path_uri(root);
        let folder = json!([{"uri": root_uri, "name": root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()}]);
        let (sh, weak, folders) = (shared.clone(), me.clone(), folder.clone());
        let handler = move |msg: Incoming| match msg {
            Incoming::Notification { method, params } => match method.as_str() {
                "textDocument/publishDiagnostics" => {
                    let Some(path) = params["uri"].as_str().and_then(uri_path) else {
                        return;
                    };
                    let g = sh.generation.fetch_add(1, Ordering::SeqCst) + 1;
                    let list = params["diagnostics"]
                        .as_array()
                        .cloned()
                        .unwrap_or_default();
                    lock(&sh.diags).insert(norm(&path), (g, path, list));
                    sh.touch();
                }
                "$/progress" => {
                    let token = match &params["token"] {
                        Value::String(s) => s.clone(),
                        t => t.to_string(),
                    };
                    match params["value"]["kind"].as_str() {
                        Some("begin") => {
                            lock(&sh.busy).insert(token);
                        }
                        Some("end") => {
                            lock(&sh.busy).remove(&token);
                        }
                        _ => {}
                    }
                    sh.touch();
                }
                _ => {}
            },
            Incoming::Request { id, method, params } => {
                let Some(p) = weak.get().and_then(Weak::upgrade) else {
                    return;
                };
                let result = match method.as_str() {
                    "workspace/configuration" => {
                        let n = params["items"].as_array().map_or(0, Vec::len);
                        Value::Array(vec![Value::Null; n])
                    }
                    "workspace/workspaceFolders" => folders.clone(),
                    _ => Value::Null,
                };
                p.respond(&id, result);
            }
            Incoming::Closed => {}
        };
        let mut cmd = Command::new(&bin);
        cmd.args(lang.args).current_dir(root);
        let proc = AcpProcess::spawn_lsp(cmd, handler).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                format!(
                    "no {} language server: install {} (or set BUNSHN_LSP_{})",
                    lang.key,
                    lang.names[lang.names.len() - 1],
                    lang.key.to_ascii_uppercase()
                )
            } else {
                format!("starting {}: {e}", bin.to_string_lossy())
            }
        })?;
        let _ = me.set(Arc::downgrade(&proc));
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": {"name": "bunshn", "version": env!("CARGO_PKG_VERSION")},
            "rootUri": root_uri,
            "rootPath": root.to_string_lossy(),
            "workspaceFolders": folder,
            "capabilities": {
                "general": {"positionEncodings": ["utf-16"]},
                "window": {"workDoneProgress": true},
                "workspace": {"configuration": true, "workspaceFolders": true},
                "textDocument": {
                    "synchronization": {"didSave": true},
                    "publishDiagnostics": {"relatedInformation": false},
                    "hover": {"contentFormat": ["markdown", "plaintext"]},
                    "definition": {"linkSupport": true},
                    "references": {},
                    "documentSymbol": {"hierarchicalDocumentSymbolSupport": true},
                },
            },
        });
        match tokio::time::timeout(INIT_TIMEOUT, proc.request("initialize", params)).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => {
                proc.kill();
                let tail = proc.stderr_tail();
                return Err(format!("{} failed to start: {e} {}", lang.key, tail.trim()));
            }
            Err(_) => {
                proc.kill();
                return Err(format!("{} language server did not answer", lang.key));
            }
        }
        proc.notify("initialized", json!({}));
        Ok(Arc::new(Self {
            proc,
            root: root.to_path_buf(),
            shared,
            docs: tokio::sync::Mutex::default(),
            last_used: Mutex::new(Instant::now()),
        }))
    }

    /// Send `abs` as it is on disk: open it, or re-send it if it changed. Returns its text and
    /// whether anything was sent.
    async fn sync(&self, abs: &Path) -> Result<(String, bool), String> {
        let text = read_text(abs)?;
        let uri = path_uri(abs);
        let mut docs = self.docs.lock().await;
        let sent = match docs.get_mut(&norm(abs)) {
            None => {
                self.proc.notify(
                    "textDocument/didOpen",
                    json!({"textDocument": {"uri": uri, "languageId": language_id(abs), "version": 1, "text": text}}),
                );
                docs.insert(
                    norm(abs),
                    Doc {
                        version: 1,
                        text: text.clone(),
                    },
                );
                true
            }
            Some(d) if d.text != text => {
                d.version += 1;
                d.text.clone_from(&text);
                self.proc.notify(
                    "textDocument/didChange",
                    json!({"textDocument": {"uri": uri, "version": d.version}, "contentChanges": [{"text": text}]}),
                );
                true
            }
            Some(_) => false,
        };
        if sent {
            self.proc.notify(
                "textDocument/didSave",
                json!({"textDocument": {"uri": uri}}),
            );
        }
        Ok((text, sent))
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        *lock(&self.last_used) = Instant::now();
        match tokio::time::timeout(REQUEST_TIMEOUT, self.proc.request(method, params)).await {
            Ok(r) => r.map_err(|e| format!("{method}: {e}")),
            Err(_) => Err(format!("{method} timed out")),
        }
    }

    fn shutdown(self: Arc<Self>) {
        tokio::spawn(async move {
            let _ = tokio::time::timeout(
                Duration::from_secs(5),
                self.proc.request("shutdown", Value::Null),
            )
            .await;
            self.proc.notify("exit", Value::Null);
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.proc.kill();
        });
    }

    /// A location result (`Location`, `LocationLink`, or a list) as [`Location`]s.
    fn locations(&self, v: &Value) -> Vec<Location> {
        let items = match v {
            Value::Array(a) => a.clone(),
            Value::Null => Vec::new(),
            one => vec![one.clone()],
        };
        let mut texts: HashMap<PathBuf, String> = HashMap::new();
        items
            .iter()
            .filter_map(|it| {
                let uri = it["uri"].as_str().or(it["targetUri"].as_str())?;
                let range = if it.get("targetSelectionRange").is_some() {
                    &it["targetSelectionRange"]
                } else {
                    &it["range"]
                };
                let path = uri_path(uri)?;
                let text = texts
                    .entry(path.clone())
                    .or_insert_with(|| read_text(&path).unwrap_or_default());
                let (line, u) = pos(&range["start"]);
                Some(Location {
                    path: rel_of(&self.root, &path),
                    line,
                    column: from_utf16(text, line, u),
                    text: text
                        .lines()
                        .nth(line as usize)
                        .unwrap_or("")
                        .trim()
                        .to_owned(),
                })
            })
            .collect()
    }
}

// ---- the set of servers ------------------------------------------------------------------

/// A server per (normalised workspace root, language key).
type Key = (String, &'static str);

pub struct Lsps {
    /// One executable for every language (tests); otherwise `BUNSHN_LSP_<KEY>`, then `PATH`.
    bin: Option<OsString>,
    clients: tokio::sync::Mutex<HashMap<Key, Arc<Client>>>,
    /// One gate per server key, held while it starts (up to a minute), so a slow start blocks
    /// only callers of that server, not every language server call.
    gates: Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
}

pub struct Diagnostics {
    pub list: Vec<LspDiagnostic>,
    pub pending: bool,
}

/// The yes to language servers among those to the project's settings (`project_trust.rs`).
pub const YES: &str = "language servers";

impl crate::Core {
    /// What the user has said. In a thread whose agent runs what it wants there is nothing to ask.
    pub(crate) fn lsp_answer(&self, thread: &ThreadId) -> Result<Option<bool>, ProtoError> {
        let store = lock(&self.store);
        let thread = store.ctx(thread)?.thread;
        Ok(match thread.permission_mode {
            PermissionMode::BypassPermissions => Some(true),
            _ => store.project_answer(&thread, YES),
        })
    }

    /// An error where a language server may not run. The user's look at a file does not ask.
    pub(crate) fn lsp_may_run(&self, thread: &ThreadId) -> Result<(), ProtoError> {
        match self.lsp_answer(thread)? {
            Some(true) => Ok(()),
            _ => Err(crate::store::bad(format!(
                "{LANGUAGE_SERVERS_OFF}, as they can run its code"
            ))),
        }
    }

    /// The same for an agent's look, which asks the user.
    pub(crate) async fn lsp_asks(&self, thread: &ThreadId) -> Result<(), String> {
        let say = |e: ProtoError| e.message;
        match self.lsp_answer(thread).map_err(say)? {
            Some(true) => return Ok(()),
            Some(false) => return Err("the user does not want language servers here".into()),
            None => {}
        }
        let card = json!({
            "Good to know": "A language server finds errors and definitions for the agent and in \
                Files. To do so it can run this project's own code, such as build scripts and \
                plugins, as you.",
            "always_allow": "Language servers in this project, for good",
        });
        let asked = self.shared.confirm_for_good(thread, LANGUAGE_SERVER, &card);
        let answer = asked.await;
        let mut store = lock(&self.store);
        let thread = store.ctx(thread).map_err(say)?.thread;
        match answer {
            Ok(for_good) => {
                store.answer_project(&thread, YES, true);
                match for_good {
                    true => store.trust_project(&thread.project_id, YES).map_err(say),
                    false => Ok(()),
                }
            }
            Err(e) => {
                if e.starts_with("the user said no") {
                    store.answer_project(&thread, YES, false);
                }
                Err(e)
            }
        }
    }
}

impl Lsps {
    pub fn new(bin: Option<OsString>) -> Arc<Self> {
        Arc::new(Self {
            bin,
            clients: tokio::sync::Mutex::default(),
            gates: Mutex::default(),
        })
    }

    /// Shut down servers idle for [`IDLE`] (or dead); runs for the server's lifetime.
    pub async fn reap(self: Arc<Self>) {
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let mut clients = self.clients.lock().await;
            let old: Vec<_> = clients
                .iter()
                .filter(|(_, c)| c.proc.is_closed() || lock(&c.last_used).elapsed() >= IDLE)
                .map(|(k, _)| k.clone())
                .collect();
            for k in old {
                if let Some(c) = clients.remove(&k) {
                    c.shutdown();
                }
            }
        }
    }

    /// Kill every language server (the server is shutting down).
    pub async fn close_all(&self) {
        for (_, c) in self.clients.lock().await.drain() {
            c.proc.kill();
        }
    }

    /// Kill the servers of one workspace root, so its folder can be removed (Windows refuses
    /// to delete a folder a process runs in).
    pub async fn close_root(&self, root: &Path) {
        let Ok(root) = crate::files::resolve(root, "") else {
            return;
        };
        let root = norm(&root);
        self.clients.lock().await.retain(|(r, _), c| {
            if *r == root {
                c.proc.kill();
            }
            *r != root
        });
    }

    /// The server for `rel` in `root` (started if needed) and the file's absolute path.
    async fn client(&self, root: &Path, rel: &str) -> Result<(Arc<Client>, PathBuf), String> {
        let root = crate::files::resolve(root, "").map_err(|e| format!("{e:#}"))?;
        let abs = crate::files::resolve(&root, rel).map_err(|e| format!("{e:#}"))?;
        let lang = lang_of(&abs).ok_or_else(|| {
            let exts: Vec<_> = LANGS.iter().flat_map(|l| l.exts.iter().copied()).collect();
            format!(
                "no language server for {rel} (supported: .{})",
                exts.join(", .")
            )
        })?;
        let key = (norm(&root), lang.key);
        let gate = lock(&self.gates).entry(key.clone()).or_default().clone();
        let _starting = gate.lock().await;
        if let Some(c) = self
            .clients
            .lock()
            .await
            .get(&key)
            .filter(|c| !c.proc.is_closed())
        {
            *lock(&c.last_used) = Instant::now();
            return Ok((c.clone(), abs));
        }
        let bin = self.bin.clone().unwrap_or_else(|| {
            let var = format!("BUNSHN_LSP_{}", lang.key.to_ascii_uppercase());
            crate::acp_adapter::resolve_bin(&var, lang.names)
        });
        let c = Client::start(bin, lang, &root).await?;
        let mut clients = self.clients.lock().await;
        if clients.len() >= MAX_SERVERS
            && let Some(k) = clients
                .iter()
                .min_by_key(|(_, c)| *lock(&c.last_used))
                .map(|(k, _)| k.clone())
            && let Some(c) = clients.remove(&k)
        {
            c.shutdown();
        }
        clients.insert(key, c.clone());
        Ok((c, abs))
    }

    /// Diagnostics for `rel`, waiting up to `wait` for the server to settle.
    pub async fn diagnostics(
        &self,
        root: &Path,
        rel: &str,
        wait: Duration,
    ) -> Result<Diagnostics, String> {
        let (c, abs) = self.client(root, rel).await?;
        let key = norm(&abs);
        let before = c.shared.generation.load(Ordering::SeqCst);
        let known = lock(&c.shared.diags).contains_key(&key);
        let (text, sent) = c.sync(&abs).await?;
        *lock(&c.last_used) = Instant::now();
        let deadline = Instant::now() + wait;
        let pending = loop {
            let fresh = lock(&c.shared.diags)
                .get(&key)
                .is_some_and(|(g, ..)| *g > before);
            if (fresh || (known && !sent)) && c.shared.quiet() {
                break false;
            }
            if Instant::now() >= deadline || c.proc.is_closed() {
                break true;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        let raw = lock(&c.shared.diags)
            .get(&key)
            .map(|(_, _, v)| v.clone())
            .unwrap_or_default();
        Ok(Diagnostics {
            list: raw.iter().map(|d| diagnostic(d, &text)).collect(),
            pending,
        })
    }

    /// Every diagnostic the running servers of `root` have published, by relative path.
    pub async fn all_diagnostics(&self, root: &Path) -> Vec<(String, Vec<LspDiagnostic>)> {
        let Ok(root) = crate::files::resolve(root, "") else {
            return Vec::new();
        };
        let r = norm(&root);
        let clients: Vec<_> = self
            .clients
            .lock()
            .await
            .iter()
            .filter(|((k, _), _)| *k == r)
            .map(|(_, c)| c.clone())
            .collect();
        let mut out = Vec::new();
        for c in clients {
            let diags: Vec<_> = lock(&c.shared.diags)
                .values()
                .filter(|(_, _, v)| !v.is_empty())
                .map(|(_, p, v)| (p.clone(), v.clone()))
                .collect();
            for (path, v) in diags {
                let text = read_text(&path).unwrap_or_default();
                out.push((
                    rel_of(&root, &path),
                    v.iter().map(|d| diagnostic(d, &text)).collect(),
                ));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// A `textDocument/*` request at a 0-based line and char column, with the file synced.
    async fn at(
        &self,
        root: &Path,
        rel: &str,
        line: u32,
        column: u32,
        method: &str,
        extra: Value,
    ) -> Result<(Arc<Client>, Value), String> {
        let (c, abs) = self.client(root, rel).await?;
        let (text, _) = c.sync(&abs).await?;
        let mut params = json!({
            "textDocument": {"uri": path_uri(&abs)},
            "position": {"line": line, "character": to_utf16(&text, line, column)},
        });
        if let (Value::Object(p), Value::Object(e)) = (&mut params, extra) {
            p.extend(e);
        }
        let v = c.request(method, params).await?;
        Ok((c, v))
    }

    pub async fn hover(
        &self,
        root: &Path,
        rel: &str,
        line: u32,
        column: u32,
    ) -> Result<String, String> {
        let (_, v) = self
            .at(root, rel, line, column, "textDocument/hover", json!({}))
            .await?;
        Ok(hover_text(&v["contents"]).trim().to_owned())
    }

    pub async fn definition(
        &self,
        root: &Path,
        rel: &str,
        line: u32,
        column: u32,
    ) -> Result<Vec<Location>, String> {
        let (c, v) = self
            .at(
                root,
                rel,
                line,
                column,
                "textDocument/definition",
                json!({}),
            )
            .await?;
        Ok(c.locations(&v))
    }

    pub async fn references(
        &self,
        root: &Path,
        rel: &str,
        line: u32,
        column: u32,
    ) -> Result<Vec<Location>, String> {
        let (c, v) = self
            .at(
                root,
                rel,
                line,
                column,
                "textDocument/references",
                json!({"context": {"includeDeclaration": true}}),
            )
            .await?;
        Ok(c.locations(&v))
    }

    /// The outline of `rel` (nested symbols flattened with a depth).
    pub async fn document_symbols(&self, root: &Path, rel: &str) -> Result<Vec<Symbol>, String> {
        let (c, abs) = self.client(root, rel).await?;
        c.sync(&abs).await?;
        let v = c
            .request(
                "textDocument/documentSymbol",
                json!({"textDocument": {"uri": path_uri(&abs)}}),
            )
            .await?;
        let path = rel_of(&c.root, &abs);
        let mut out = Vec::new();
        fn walk(items: &[Value], depth: u32, path: &str, c: &Client, out: &mut Vec<Symbol>) {
            for s in items {
                let (line, file) = match s.get("location") {
                    Some(loc) => (
                        pos(&loc["range"]["start"]).0,
                        loc["uri"]
                            .as_str()
                            .and_then(uri_path)
                            .map_or_else(|| path.to_owned(), |p| rel_of(&c.root, &p)),
                    ),
                    None => (pos(&s["selectionRange"]["start"]).0, path.to_owned()),
                };
                out.push(Symbol {
                    name: s["name"].as_str().unwrap_or("").to_owned(),
                    kind: symbol_kind(s["kind"].as_u64().unwrap_or(0)),
                    detail: s["detail"]
                        .as_str()
                        .filter(|d| !d.is_empty())
                        .map(str::to_owned),
                    path: file,
                    line,
                    depth,
                });
                if let Some(children) = s["children"].as_array() {
                    walk(children, depth + 1, path, c, out);
                }
            }
        }
        walk(
            v.as_array().map_or(&[][..], Vec::as_slice),
            0,
            &path,
            &c,
            &mut out,
        );
        Ok(out)
    }

    /// `workspace/symbol` across the running servers of `root`, plus the one for `rel` if given.
    pub async fn workspace_symbols(
        &self,
        root: &Path,
        rel: Option<&str>,
        query: &str,
    ) -> Result<Vec<Symbol>, String> {
        if let Some(rel) = rel {
            self.client(root, rel).await?;
        }
        let r = crate::files::resolve(root, "")
            .map(|p| norm(&p))
            .map_err(|e| format!("{e:#}"))?;
        let clients: Vec<_> = self
            .clients
            .lock()
            .await
            .iter()
            .filter(|((k, _), _)| *k == r)
            .map(|(_, c)| c.clone())
            .collect();
        if clients.is_empty() {
            return Err("no language server is running here yet: pass a path to start one".into());
        }
        let mut out = Vec::new();
        for c in clients {
            let v = c
                .request("workspace/symbol", json!({"query": query}))
                .await?;
            for s in v.as_array().into_iter().flatten() {
                let loc = &s["location"];
                let Some(p) = loc["uri"].as_str().and_then(uri_path) else {
                    continue;
                };
                out.push(Symbol {
                    name: s["name"].as_str().unwrap_or("").to_owned(),
                    kind: symbol_kind(s["kind"].as_u64().unwrap_or(0)),
                    detail: s["containerName"]
                        .as_str()
                        .filter(|d| !d.is_empty())
                        .map(str::to_owned),
                    path: rel_of(&c.root, &p),
                    line: pos(&loc["range"]["start"]).0,
                    depth: 0,
                });
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uris_round_trip() {
        let p = if cfg!(windows) {
            PathBuf::from(r"C:\Work dir\a#b.rs")
        } else {
            PathBuf::from("/work dir/a#b.rs")
        };
        let uri = path_uri(&p);
        assert!(uri.contains("Work%20dir") || uri.contains("work%20dir"));
        assert!(uri.contains("a%23b.rs"));
        assert_eq!(uri_path(&uri).unwrap(), p);
        if cfg!(windows) {
            assert_eq!(
                uri_path("file:///c%3A/x/y.rs").unwrap(),
                PathBuf::from(r"c:\x\y.rs")
            );
        }
    }

    #[test]
    fn utf16_columns() {
        let text = "a😀b\nxyz";
        assert_eq!(to_utf16(text, 0, 2), 3);
        assert_eq!(from_utf16(text, 0, 3), 2);
        assert_eq!(from_utf16(text, 1, 2), 2);
    }

    #[test]
    fn relative_paths() {
        let (root, inside) = if cfg!(windows) {
            (
                PathBuf::from(r"C:\W\p"),
                PathBuf::from(r"c:\w\p\src\Main.rs"),
            )
        } else {
            (PathBuf::from("/w/p"), PathBuf::from("/w/p/src/Main.rs"))
        };
        assert_eq!(rel_of(&root, &inside), "src/Main.rs");
    }

    #[test]
    fn hover_shapes() {
        assert_eq!(hover_text(&json!({"kind": "markdown", "value": "x"})), "x");
        assert_eq!(
            hover_text(&json!([{"language": "rust", "value": "fn a()"}, "doc"])),
            "```rust\nfn a()\n```\n\ndoc"
        );
    }
}
