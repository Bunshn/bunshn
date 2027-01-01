//! Generic JSON-RPC 2.0 client over a child process's stdio, as used by the Agent Client
//! Protocol (newline-delimited JSON) and language servers (`Content-Length` framing). It knows nothing about ACP methods: it correlates
//! requests with responses and hands everything the agent sends (notifications and requests)
//! to a synchronous handler, in order, before any later response is delivered.

use crate::limited::{self, Lines};
use std::{
    collections::HashMap,
    fmt, io,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use crate::store::lock;
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufRead, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, Command},
    sync::{mpsc, oneshot},
};

/// A message from the agent that is not a response to one of our requests.
pub enum Incoming {
    Notification {
        method: String,
        params: Value,
    },
    /// The agent expects an answer through [`AcpProcess::respond`] or [`AcpProcess::respond_error`].
    Request {
        id: Value,
        method: String,
        params: Value,
    },
    /// stdout closed: the process exited or was killed.
    Closed,
}

#[derive(Debug, Clone)]
pub struct RpcError {
    pub code: i64,
    pub message: String,
}

impl fmt::Display for RpcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (code {})", self.message, self.code)
    }
}

impl RpcError {
    fn closed() -> Self {
        Self {
            code: -1,
            message: "agent process closed".to_owned(),
        }
    }
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, RpcError>>>>>;

pub struct AcpProcess {
    out: mpsc::UnboundedSender<String>,
    pending: Pending,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    child: Mutex<Child>,
    tree: Arc<crate::job::Tree>,
    stderr_tail: Arc<Mutex<String>>,
}

/// Keep the last 2 KB a child writes to stderr in `tail` (it explains a crash); the task ends
/// when stderr closes.
pub fn keep_stderr_tail(
    mut stderr: tokio::process::ChildStderr,
    tail: Arc<Mutex<String>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut chunk = [0u8; 1024];
        while let Ok(n) = stderr.read(&mut chunk).await {
            if n == 0 {
                break;
            }
            let mut buf = lock(&tail);
            buf.push_str(&String::from_utf8_lossy(&chunk[..n]));
            let keep = buf.len().saturating_sub(2048);
            let keep = (keep..=buf.len())
                .find(|&i| buf.is_char_boundary(i))
                .unwrap_or(0);
            buf.drain(..keep);
        }
    })
}

impl AcpProcess {
    /// Spawn `cmd` (stdio is configured here) and start the reader. `handler` runs on the
    /// reader task, so it must not block.
    pub fn spawn(
        cmd: Command,
        handler: impl Fn(Incoming) + Send + 'static,
    ) -> std::io::Result<Arc<Self>> {
        Self::spawn_framed(cmd, false, handler)
    }

    /// [`Self::spawn`] with LSP framing: each message is `Content-Length: N\r\n\r\n` + body.
    pub fn spawn_lsp(
        cmd: Command,
        handler: impl Fn(Incoming) + Send + 'static,
    ) -> std::io::Result<Arc<Self>> {
        Self::spawn_framed(cmd, true, handler)
    }

    fn spawn_framed(
        mut cmd: Command,
        lsp: bool,
        handler: impl Fn(Incoming) + Send + 'static,
    ) -> std::io::Result<Arc<Self>> {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        crate::job::skip_current_dir(&mut cmd);
        // Language servers are not agents.
        match lsp {
            true => crate::job::prepare(&mut cmd),
            false => crate::job::prepare_agent(&mut cmd),
        }
        let mut child = cmd.spawn()?;
        let mut stdin = child.stdin.take().expect("piped");
        let stdout = child.stdout.take().expect("piped");
        let stderr = child.stderr.take().expect("piped");

        let (out, mut rx) = mpsc::unbounded_channel::<String>();
        tokio::spawn(async move {
            while let Some(line) = rx.recv().await {
                let (head, tail) = if lsp {
                    (format!("Content-Length: {}\r\n\r\n", line.len()), "")
                } else {
                    (String::new(), "\n")
                };
                if stdin.write_all(head.as_bytes()).await.is_err()
                    || stdin.write_all(line.as_bytes()).await.is_err()
                    || stdin.write_all(tail.as_bytes()).await.is_err()
                    || stdin.flush().await.is_err()
                {
                    break;
                }
            }
        });

        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let stderr_done = keep_stderr_tail(stderr, stderr_tail.clone());

        let tree = match lsp {
            true => crate::job::contain(&child),
            false => crate::job::contain_agent(&child),
        };
        let pending: Pending = Arc::default();
        let closed = Arc::new(AtomicBool::new(false));
        let (p, c) = (pending.clone(), closed.clone());
        // Weak: the reader must not keep the tree from being let go.
        let tree = Arc::new(tree);
        let (end, said) = (Arc::downgrade(&tree), stderr_tail.clone());
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut refused = None;
            loop {
                let line = match read_message(&mut reader, lsp).await {
                    Ok(Some(line)) => line,
                    Ok(None) => break,
                    Err(e) => {
                        refused = Some(e.to_string());
                        if let Some(tree) = end.upgrade() {
                            tree.kill();
                        }
                        break;
                    }
                };
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    eprintln!("json-rpc: unparseable message: {line:.120}");
                    continue;
                };
                dispatch(v, &p, &handler);
            }
            c.store(true, Ordering::SeqCst);
            // Let the last stderr arrive (it names why the process ended); a grandchild may
            // hold the pipe open, so not for long.
            let _ = tokio::time::timeout(std::time::Duration::from_millis(500), stderr_done).await;
            if let Some(why) = refused {
                said.lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone_from(&why);
                for (_, asked) in lock(&p).drain() {
                    let _ = asked.send(Err(RpcError {
                        code: -1,
                        message: why.clone(),
                    }));
                }
            }
            lock(&p).clear(); // waiting requests see the closed channel
            handler(Incoming::Closed);
        });

        Ok(Arc::new(Self {
            out,
            pending,
            next_id: 1.into(),
            closed,
            tree,
            child: Mutex::new(child),
            stderr_tail,
        }))
    }

    fn send(&self, v: Value) {
        let _ = self.out.send(v.to_string());
    }

    /// The request is sent by the call itself, in order with the others; await its answer or
    /// drop it.
    pub fn request(
        &self,
        method: &str,
        params: Value,
    ) -> impl Future<Output = Result<Value, RpcError>> + use<> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        lock(&self.pending).insert(id, tx);
        if self.closed.load(Ordering::SeqCst) {
            lock(&self.pending).remove(&id);
        } else {
            self.send(json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
        }
        async { rx.await.unwrap_or_else(|_| Err(RpcError::closed())) }
    }

    pub fn notify(&self, method: &str, params: Value) {
        self.send(json!({"jsonrpc": "2.0", "method": method, "params": params}));
    }

    pub fn respond(&self, id: &Value, result: Value) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "result": result}));
    }

    pub fn respond_error(&self, id: &Value, code: i64, message: &str) {
        self.send(json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}}));
    }

    /// Whether stdout closed (the process exited or was killed).
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    pub fn kill(&self) {
        self.tree.kill();
        let _ = lock(&self.child).start_kill();
    }

    /// The process and everything it started.
    pub fn tree(&self) -> &crate::job::Tree {
        &self.tree
    }

    /// The last couple of KB the process wrote to stderr.
    pub fn stderr_tail(&self) -> String {
        lock(&self.stderr_tail).clone()
    }
}

const MAX_LSP_MESSAGE: usize = 64 * 1024 * 1024;

/// The next message: a non-empty line, or with `lsp` a `Content-Length` framed body. `None` at
/// the end of the stream, an error above the limit.
async fn read_message<R: AsyncBufRead + Unpin>(r: &mut R, lsp: bool) -> io::Result<Option<String>> {
    let mut lines = Lines::new(&mut *r);
    let mut len = None;
    loop {
        let Some(l) = lines.next_line().await? else {
            return Ok(None);
        };
        let l = l.trim_end_matches('\r');
        if !lsp {
            if !l.is_empty() {
                return Ok(Some(l.to_owned()));
            }
        } else if l.is_empty() {
            if len.is_some() {
                break;
            }
        } else if let Some((k, v)) = l.split_once(':')
            && k.eq_ignore_ascii_case("content-length")
        {
            len = v.trim().parse::<usize>().ok();
        }
    }
    // A language server's claimed length is not trusted with an allocation of any size.
    let Some(len) = len else {
        return Ok(None);
    };
    if len > MAX_LSP_MESSAGE {
        return Err(limited::too_long(MAX_LSP_MESSAGE));
    }
    let mut body = vec![0; len];
    r.read_exact(&mut body).await?;
    Ok(Some(String::from_utf8_lossy(&body).into_owned()))
}

fn dispatch(mut v: Value, pending: &Pending, handler: &impl Fn(Incoming)) {
    let method = v["method"].as_str().map(str::to_owned);
    // Moved out, not cloned: every streamed delta passes through here.
    let params = v.get_mut("params").map(Value::take).unwrap_or_default();
    match (method, v.get("id").filter(|i| !i.is_null())) {
        (Some(method), Some(id)) => handler(Incoming::Request {
            id: id.clone(),
            method,
            params,
        }),
        (Some(method), None) => handler(Incoming::Notification { method, params }),
        (None, Some(id)) => {
            let Some(tx) = id.as_u64().and_then(|id| lock(pending).remove(&id)) else {
                return;
            };
            let _ = tx.send(match v.get("error") {
                Some(e) => Err(RpcError {
                    code: e["code"].as_i64().unwrap_or(0),
                    message: e["message"].as_str().unwrap_or("error").to_owned(),
                }),
                None => Ok(v["result"].clone()),
            });
        }
        (None, None) => {}
    }
}

#[cfg(test)]
mod tests {
    use tokio::io::{BufReader, repeat};

    use super::*;

    #[tokio::test]
    async fn a_message_has_a_limit_in_both_framings() {
        let mut r = &b"\n{}\r\nContent-Length: 2\r\n\r\n[]"[..];
        assert_eq!(read_message(&mut r, false).await.unwrap().unwrap(), "{}");
        assert_eq!(read_message(&mut r, true).await.unwrap().unwrap(), "[]");
        let mut endless = BufReader::new(repeat(b'x'));
        for lsp in [false, true] {
            assert!(read_message(&mut endless, lsp).await.is_err());
        }
        let claimed = format!("Content-Length: {}\r\n\r\n", usize::MAX);
        assert!(read_message(&mut claimed.as_bytes(), true).await.is_err());
    }
}
