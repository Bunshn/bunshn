//! Background network loop per environment: connect, resume from `last_seq`, forward updates
//! to the UI. Transports: the local server (`pairing.json`), a paired QUIC server, or
//! `ssh host bunshn-server --stdio`.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow};
use async_channel::{Receiver, Sender};
use bunshn_client::{
    ClientRx, ClientTx, Welcome, from_stream, handshake, load_pairing, open_quic,
    server_update::Known,
};
use bunshn_protocol::{
    ClientMsg, EphemeralEvent, Event, Pairing, Request, Response, ServerMsg, Snapshot, Unsent,
    UpdateAsk,
};
use futures_lite::{AsyncBufReadExt as _, AsyncReadExt as _, io::BufReader};

use crate::env::{EnvId, Kind};

pub enum Status {
    Connecting,
    Connected,
    Disconnected(String),
}

// Events dominate the traffic and are handled at once; boxing each would only add allocations.
#[allow(clippy::large_enum_variant)]
pub enum NetEvent {
    Status(Status),
    /// The server's version, after each handshake.
    Version(String),
    /// A paired server gave a new token (tokens expire and are swapped while in use): keep it.
    Token(String),
    Snapshot(Snapshot),
    /// Every unsent text the server has, at each connect.
    Unsent(Vec<Unsent>),
    Event(Event),
    Ephemeral(EphemeralEvent),
}

/// Outcome of a request: the server's response, or an error message.
pub type Reply = Result<Response, String>;

/// A request from the UI plus where to deliver its reply. If the connection drops first,
/// `reply` is dropped and the receiver sees a closed channel.
pub struct Cmd {
    pub req: Request,
    pub reply: Sender<Reply>,
}

type Pending = Arc<Mutex<HashMap<u64, Sender<Reply>>>>;

const MIN_BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(10);
/// Retry interval after the server refused this app's protocol version. A rejected token
/// keeps the normal backoff, so a re-pair takes effect soon.
const REFUSED_BACKOFF: Duration = Duration::from_secs(60);
/// How long a handshake with the local server may take before it counts as not running.
const LOCAL_HANDSHAKE: Duration = Duration::from_millis(500);

/// A look may have to ask GitHub first.
const UPDATE_ANSWER: Duration = Duration::from_secs(60);

/// Runs until the UI drops its receiver or closes `cmds` (the environment was removed).
pub async fn run(
    env: EnvId,
    mut kind: Kind,
    data_dir: PathBuf,
    ui: Sender<(EnvId, NetEvent)>,
    cmds: Receiver<Cmd>,
) {
    let mut last_seq = None;
    let mut backoff = MIN_BACKOFF;
    let mut refused = false;
    let send = |ev| ui.send((env.clone(), ev));
    loop {
        // After a refusal the reason stays on screen while the retry runs.
        if cmds.is_closed()
            || (!refused && send(NetEvent::Status(Status::Connecting)).await.is_err())
        {
            return;
        }
        let res = session(
            &mut kind,
            &data_dir,
            &mut last_seq,
            &mut backoff,
            &env,
            &ui,
            &cmds,
        )
        .await;
        refused = res
            .as_ref()
            .is_err_and(|e| e.is::<bunshn_client::Refused>());
        let reason = match res {
            Ok(()) => "connection closed".to_owned(),
            Err(e) => format!("{e:#}"),
        };
        if cmds.is_closed()
            || send(NetEvent::Status(Status::Disconnected(reason)))
                .await
                .is_err()
        {
            return;
        }
        // A refused version fails the same way until someone updates.
        smol::Timer::after(if refused { REFUSED_BACKOFF } else { backoff }).await;
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// An open transport plus, for SSH, the child's stderr (where `ssh` explains failures).
struct Open {
    tx: ClientTx,
    rx: ClientRx,
    token: String,
    stderr: Option<smol::process::ChildStderr>,
}

/// The `ssh` executable: `BUNSHN_SSH_BIN` or `ssh` on `PATH`.
fn ssh_bin() -> std::ffi::OsString {
    std::env::var_os("BUNSHN_SSH_BIN").unwrap_or_else(|| "ssh".into())
}

async fn open(kind: &Kind, data_dir: &Path) -> Result<Open> {
    let quic = |p: Pairing| async move {
        let (tx, rx) = open_quic(&p).await?;
        Ok(Open {
            tx,
            rx,
            token: p.token,
            stderr: None,
        })
    };
    // Re-read each time: the local server may have been (re)started since. A live server on
    // loopback answers in milliseconds; a `pairing.json` left by a server that has quit would
    // otherwise hold the handshake until QUIC's 8 s idle timeout.
    // `check` looks at the server lock first; not while our own server is starting, since
    // holding the lock for that instant could make it fail.
    let local = |check: bool| async move {
        let p = load_pairing(data_dir)?;
        if check && !bunshn_update::server_holds(data_dir) {
            return Err(anyhow!("no local server is running"));
        }
        smol::future::or(quic(p), async {
            smol::Timer::after(LOCAL_HANDSHAKE).await;
            Err(anyhow!("no local server answered"))
        })
        .await
    };
    match kind {
        Kind::Local => match local(true).await {
            Ok(o) => Ok(o),
            Err(first) => {
                // Nothing answers: start the bundled server, then wait for it to come up.
                let started = std::time::SystemTime::now();
                if !start_local_server(data_dir)? {
                    // Often started from inside the zip, where Windows unpacks one file alone.
                    return Err(anyhow!(
                        "bunshn-server is missing. Unpack the whole download, then start \
                         bunshn-desktop from that folder."
                    ));
                }
                // The server rewrites `pairing.json` once it listens; dialling the old one
                // before that would only wait out the handshake timeout. (A server we started
                // earlier may still be coming up and not rewrite it, hence the 2 s limit.)
                let fresh = || {
                    std::fs::metadata(data_dir.join("pairing.json"))
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t >= started)
                };
                let mut last = first;
                for _ in 0..200 {
                    smol::Timer::after(Duration::from_millis(50)).await;
                    if !fresh() && started.elapsed().unwrap_or_default() < Duration::from_secs(2) {
                        continue;
                    }
                    match local(false).await {
                        Ok(o) => return Ok(o),
                        Err(e) => last = e,
                    }
                }
                let log = data_dir.join("server.log");
                Err(last.context(format!(
                    "bunshn-server did not start, see {}",
                    log.display()
                )))
            }
        },
        Kind::Quic {
            addr,
            cert_sha256,
            token,
        } => {
            quic(Pairing {
                addr: addr.clone(),
                cert_sha256: cert_sha256.clone(),
                token: token.clone(),
            })
            .await
        }
        Kind::Ssh { host, command } => {
            let mut cmd = smol::process::Command::new(ssh_bin());
            // No terminal, so no password prompt: keys or an agent only. Keep-alives find a
            // dead link within ~15s.
            cmd.args([
                "-T",
                "-o",
                "BatchMode=yes",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=5",
                "-o",
                "ServerAliveCountMax=3",
                "--",
                host,
                command,
            ])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
            #[cfg(windows)]
            {
                use smol::process::windows::CommandExt as _;
                const CREATE_NO_WINDOW: u32 = 0x0800_0000;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let mut child = cmd.spawn().context("starting ssh")?;
            let (out, inp, err) = (
                child.stdout.take().context("ssh stdout")?,
                child.stdin.take().context("ssh stdin")?,
                child.stderr.take(),
            );
            let (tx, rx) = from_stream(out, inp, child);
            Ok(Open {
                tx,
                rx,
                // SSH authenticated us; the remote `--stdio` proxy supplies the token.
                token: String::new(),
                stderr: err,
            })
        }
    }
}

/// The server this desktop started, if any. It runs `--owned`: it holds our stdin pipe and
/// shuts down when this process exits (Quit in the tray), not when the window hides.
static LOCAL_SERVER: Mutex<Option<std::process::Child>> = Mutex::new(None);

/// Settings > "Allow other devices": the server we start listens on every network.
static LISTEN_PUBLIC: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_listen_public(on: bool) {
    LISTEN_PUBLIC.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// `BUNSHN_SERVER_BIN`, or `bunshn-server` beside this executable.
fn server_bin() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("BUNSHN_SERVER_BIN") {
        return Some(p.into());
    }
    let bin = crate::update::program()?
        .with_file_name(format!("bunshn-server{}", std::env::consts::EXE_SUFFIX));
    bin.is_file().then_some(bin)
}

/// Whether the local server is the one this desktop started, and ends with it.
pub(crate) fn owns_server() -> bool {
    let mut slot = LOCAL_SERVER.lock().unwrap_or_else(|e| e.into_inner());
    slot.as_mut()
        .is_some_and(|child| matches!(child.try_wait(), Ok(None)))
}

/// Start the bundled server unless ours is still running. False when there is none to start.
fn start_local_server(data_dir: &Path) -> Result<bool> {
    let mut slot = LOCAL_SERVER.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(child) = slot.as_mut()
        && child.try_wait().ok().flatten().is_none()
    {
        return Ok(true);
    }
    let Some(bin) = server_bin() else {
        return Ok(false);
    };
    std::fs::create_dir_all(data_dir).ok();
    let log_path = data_dir.join("server.log");
    // Keep the last run's log (it may hold the panic that ended it).
    let _ = std::fs::rename(&log_path, data_dir.join("server.log.1"));
    let log = std::fs::File::create(&log_path).context("server.log")?;
    let mut cmd = std::process::Command::new(&bin);
    cmd.arg("--data-dir").arg(data_dir).arg("--owned");
    let public = LISTEN_PUBLIC.load(std::sync::atomic::Ordering::Relaxed);
    let (host, port) = bunshn_protocol::DEFAULT_ADDR
        .split_once(':')
        .unwrap_or(("127.0.0.1", "7878"));
    let host = if public { "0.0.0.0" } else { host };
    // The normal Bunshn has the usual port; any free one does for an instance beside it.
    let port = crate::chrome::instance().map_or(port, |_| "0");
    cmd.arg("--addr").arg(format!("{host}:{port}"));
    cmd.stdin(std::process::Stdio::piped())
        .stdout(log.try_clone()?)
        .stderr(log);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200; // Ctrl+C in a terminal leaves it alone
        cmd.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
    }
    let child = cmd
        .spawn()
        .with_context(|| format!("starting {}", bin.display()))?;
    *slot = Some(child);
    Ok(true)
}

/// Last lines of `ssh`'s stderr, read until it closes or a second passes.
async fn ssh_reason(stderr: Option<smol::process::ChildStderr>) -> Option<String> {
    let mut err = stderr?;
    let mut text = String::new();
    let read = async {
        let _ = err.read_to_string(&mut text).await;
    };
    smol::future::or(read, async {
        smol::Timer::after(Duration::from_secs(1)).await;
    })
    .await;
    let text = text.trim();
    (!text.is_empty()).then(|| text.lines().rev().take(3).collect::<Vec<_>>().join(" · "))
}

/// Open, authenticate and read the `Welcome`. SSH failures carry `ssh`'s own message.
async fn connect(
    kind: &Kind,
    data_dir: &Path,
    last_seq: Option<u64>,
) -> Result<(
    ClientTx,
    ClientRx,
    Option<smol::process::ChildStderr>,
    Welcome,
)> {
    let Open {
        mut tx,
        mut rx,
        token,
        stderr,
    } = open(kind, data_dir).await?;
    // `ssh`'s own limits cover a dead link, not a remote command that never answers.
    match answered(HANDSHAKE, handshake(&mut tx, &mut rx, &token, last_seq)).await {
        Ok(w) => Ok((tx, rx, stderr, w)),
        // The server's own reason beats whatever `ssh` printed.
        Err(e) if e.is::<bunshn_client::Refused>() => Err(e),
        Err(e) => {
            drop((tx, rx));
            match ssh_reason(stderr).await {
                Some(why) => Err(anyhow!("{why}")),
                None => Err(e),
            }
        }
    }
}

const HANDSHAKE: Duration = Duration::from_secs(20);

/// `asked`, or an error once `limit` has passed without its answer.
async fn answered<T>(limit: Duration, asked: impl Future<Output = Result<T>>) -> Result<T> {
    let late = async {
        smol::Timer::after(limit).await;
        Err(anyhow!("it did not answer"))
    };
    smol::future::or(asked, late).await
}

/// `ClientMsg::Update` on a connection of its own.
pub async fn ask_update(kind: &Kind, data_dir: &Path, ask: UpdateAsk) -> Known {
    let asked = async {
        let Open {
            mut tx,
            mut rx,
            token,
            stderr,
        } = open(kind, data_dir).await?;
        match bunshn_client::ask_update(&mut tx, &mut rx, &token, ask).await {
            Ok(state) => {
                tx.close();
                Ok(Known::Answer(state))
            }
            Err(e) if e.is::<bunshn_client::TooOld>() => Ok(Known::TooOld),
            Err(e) => {
                drop((tx, rx));
                match ssh_reason(stderr).await {
                    Some(why) if bunshn_client::too_old_over_ssh(&why) => Ok(Known::TooOld),
                    Some(why) => Err(anyhow!("{why}")),
                    None => Err(e),
                }
            }
        }
    };
    let late = async {
        smol::Timer::after(UPDATE_ANSWER).await;
        Err(anyhow!("it did not answer"))
    };
    smol::future::or(asked, late)
        .await
        .unwrap_or_else(|e| Known::Failed(format!("{e:#}")))
}

/// Try a connection without keeping it: the server version, its number of projects and, for
/// a paired server, the token to keep (the pairing code typed in is spent by this).
pub async fn test(kind: Kind, data_dir: PathBuf) -> Result<(String, usize, Option<String>)> {
    let (mut tx, mut rx, _err, w) = connect(&kind, &data_dir, None).await?;
    let token = match kind {
        Kind::Quic { .. } => Some(bunshn_client::pair_token(&mut tx, &mut rx).await?),
        _ => None,
    };
    tx.close();
    Ok((
        w.server_version,
        w.snapshot.map_or(0, |s| s.projects.len()),
        token,
    ))
}

/// The id of the request that asks a paired server for the next token. Others start at 1.
const TOKEN_ID: u64 = 0;

async fn session(
    kind: &mut Kind,
    data_dir: &Path,
    last_seq: &mut Option<u64>,
    backoff: &mut Duration,
    env: &EnvId,
    ui: &Sender<(EnvId, NetEvent)>,
    cmds: &Receiver<Cmd>,
) -> Result<()> {
    let send = |ev| ui.send((env.clone(), ev));
    let (mut tx, mut rx, stderr, welcome) = connect(kind, data_dir, *last_seq).await?;
    // A paired server swaps tokens while they are in use: ask at every connect.
    if let Kind::Quic { .. } = kind {
        let req = Request::PairToken;
        tx.send(&ClientMsg::Request { id: TOKEN_ID, req }).await?;
    }
    *backoff = MIN_BACKOFF;
    send(NetEvent::Version(welcome.server_version)).await?;
    if let Some(snapshot) = welcome.snapshot {
        *last_seq = Some(welcome.seq);
        send(NetEvent::Snapshot(snapshot)).await?;
    }
    send(NetEvent::Unsent(welcome.unsent)).await?;
    // Requests issued while disconnected are stale; drop them (closing their reply channels).
    // Before Connected: the UI sends its start-up requests on Connected, and they must stay.
    while cmds.try_recv().is_ok() {}
    send(NetEvent::Status(Status::Connected)).await?;
    let pending = Pending::default();
    let writer = async {
        let mut next_id = 0u64;
        loop {
            let Cmd { req, reply } = cmds.recv().await?;
            next_id += 1;
            lock(&pending).insert(next_id, reply);
            tx.send(&ClientMsg::Request { id: next_id, req }).await?;
        }
    };
    let reader = async {
        loop {
            match rx.recv().await? {
                ServerMsg::Event { seq, event } => {
                    *last_seq = Some(seq);
                    send(NetEvent::Event(event)).await?;
                }
                ServerMsg::Response {
                    id: TOKEN_ID,
                    result,
                } => {
                    // Kept here for the next hello, and by the UI for the next launch.
                    if let (Kind::Quic { token, .. }, Ok(Response::Text(new))) =
                        (&mut *kind, result)
                        && *token != new
                    {
                        token.clone_from(&new);
                        send(NetEvent::Token(new)).await?;
                    }
                }
                ServerMsg::Response { id, result } => {
                    let reply = lock(&pending).remove(&id);
                    if let Some(reply) = reply {
                        let _ = reply.send(result.map_err(|e| e.message)).await;
                    }
                }
                ServerMsg::Ephemeral(ev) => send(NetEvent::Ephemeral(ev)).await?,
                ServerMsg::Welcome { .. } => {}
                // Only answers `ClientMsg::Update`, which this connection never sends.
                ServerMsg::Update(_) => {}
            }
        }
    };
    // The remote server logs to stderr; drain it so `ssh` never blocks on a full pipe.
    let drain = async {
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            while let Some(Ok(_)) = futures_lite::StreamExt::next(&mut lines).await {}
        }
        std::future::pending::<Result<()>>().await
    };
    smol::future::race(smol::future::race(writer, reader), drain).await
}

fn lock(p: &Pending) -> std::sync::MutexGuard<'_, HashMap<u64, Sender<Reply>>> {
    p.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::answered;

    #[test]
    fn a_handshake_that_never_answers_is_given_up() {
        let never = std::future::pending::<anyhow::Result<()>>();
        let gave_up = smol::block_on(answered(Duration::from_millis(10), never));
        assert_eq!(gave_up.unwrap_err().to_string(), "it did not answer");
    }
}
