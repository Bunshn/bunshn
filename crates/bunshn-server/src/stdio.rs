//! `bunshn-server --stdio`: the protocol over stdin/stdout, for `ssh host bunshn-server --stdio`.
//!
//! SSH has already authenticated the user, so the client's hello token is replaced with the
//! local one. The frames go to the server already running on this machine (found through
//! `pairing.json`), or to one started in this process on a loopback port, which lives as
//! long as the SSH session. Nothing but frames is written to stdout.

use std::{net::SocketAddr, path::Path, time::Duration};

use anyhow::{Context, Result, bail};
use bunshn_client::{ClientRx, ClientTx};
use bunshn_protocol::{
    ClientMsg, EphemeralEvent, ErrorCode, MAX_FRAME, PROTOCOL_VERSION, ProtoError, ServerMsg,
    UpdateAsk, decode, encode,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{Config, Server};

/// How long a server that runs may take to answer: less than the desktop waits for its welcome,
/// so that it can still say why there is none.
const ANSWER: Duration = Duration::from_secs(15);

/// stdin, read by a thread of its own. With tokio's own stdin the process would stay until the
/// client says something, and a waiting client would never learn that the server is gone.
fn stdin() -> tokio::io::DuplexStream {
    use std::io::Read as _;
    let (ours, mut theirs) = tokio::io::duplex(64 * 1024);
    let rt = tokio::runtime::Handle::current();
    std::thread::spawn(move || {
        let mut buf = vec![0u8; 64 * 1024];
        while let Ok(n @ 1..) = std::io::stdin().read(&mut buf)
            && rt.block_on(theirs.write_all(&buf[..n])).is_ok()
        {}
    });
    ours
}

/// Proxy stdin/stdout to a local server until either side closes.
pub async fn run(config: Config) -> Result<()> {
    let mut stdin = stdin();
    let mut stdout = tokio::io::stdout();

    // The first frame must be the hello.
    let mut prefix = [0u8; 4];
    stdin
        .read_exact(&mut prefix)
        .await
        .context("reading hello")?;
    let len = u32::from_le_bytes(prefix) as usize;
    if len > MAX_FRAME {
        bail!("hello frame too large");
    }
    let mut frame = prefix.to_vec();
    frame.resize(4 + len, 0);
    stdin.read_exact(&mut frame[4..]).await?;
    let (protocol_version, last_seq) = match decode::<ClientMsg>(&frame)? {
        ClientMsg::Hello {
            protocol_version,
            last_seq,
            ..
        } => (protocol_version, last_seq),
        ClientMsg::Update { ask, .. } => return update(&config, &mut stdout, ask).await,
        ClientMsg::Request { .. } => bail!("expected hello"),
    };
    if protocol_version != PROTOCOL_VERSION {
        let why = bunshn_protocol::version_mismatch(PROTOCOL_VERSION, protocol_version);
        return refuse(&mut stdout, why).await;
    }

    let (mut tx, mut rx, own) = upstream(&config).await?;
    let pairing = bunshn_client::load_pairing(&config.data_dir)?;
    tx.write_raw(&encode(&ClientMsg::Hello {
        protocol_version,
        token: pairing.token,
        last_seq,
    })?)
    .await?;

    let up = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = stdin.read(&mut buf).await?;
            if n == 0 {
                return Ok::<_, anyhow::Error>(());
            }
            tx.write_raw(&buf[..n]).await?;
        }
    };
    let mut sent = false;
    // The server takes this proxy for its own machine's client, but the client is elsewhere:
    // the restart is not for it, and an older one could not read it.
    let restart = encode(&ServerMsg::Ephemeral(EphemeralEvent::RestartToUpdate))?;
    let down = async {
        let mut buf = vec![0u8; 64 * 1024];
        let mut frames = Vec::new();
        loop {
            let n = rx.read_raw(&mut buf).await?;
            if n == 0 {
                return Ok::<_, anyhow::Error>(());
            }
            frames.extend_from_slice(&buf[..n]);
            let mut done = 0;
            while let Some(prefix) = frames[done..].first_chunk::<4>() {
                let end = done + 4 + u32::from_le_bytes(*prefix) as usize;
                if end > frames.len() {
                    break;
                }
                if frames[done..end] != restart {
                    sent = true;
                    stdout.write_all(&frames[done..end]).await?;
                }
                done = end;
            }
            frames.drain(..done);
            stdout.flush().await?;
        }
    };
    let res = tokio::select! {
        r = up => r,
        r = down => r,
    };
    // The server closed before its Welcome (it runs another version than this proxy, say):
    // tell the client why instead of ending in silence.
    if !sent && let Some(why) = tx.close_reason() {
        return refuse(&mut stdout, why).await;
    }
    // Its agents end with it.
    if let Some(server) = own {
        server.shutdown().await;
    }
    res
}

/// `ClientMsg::Update` over SSH: the running server answers. Without one, nothing here can
/// update, and no server is started for the question.
async fn update(config: &Config, stdout: &mut tokio::io::Stdout, ask: UpdateAsk) -> Result<()> {
    let state = match dial(&config.data_dir).await? {
        Some((mut tx, mut rx)) => {
            let token = bunshn_client::load_pairing(&config.data_dir)?.token;
            match bunshn_client::ask_update(&mut tx, &mut rx, &token.0, ask).await {
                Ok(state) => state,
                // The client reads this: the program on disk is newer than the running one.
                Err(e) if e.is::<bunshn_client::TooOld>() => bail!("expected hello"),
                Err(e) => return Err(e),
            }
        }
        None => crate::update::by_hand("Bunshn does not run on that computer just now"),
    };
    stdout
        .write_all(&encode(&ServerMsg::Update(state))?)
        .await?;
    stdout.flush().await?;
    Ok(())
}

/// Answer the hello with an error reply instead of a Welcome. Clients of every version decode
/// it: `ServerMsg::Response` and `ProtoError` have not changed since protocol 1.
async fn refuse(stdout: &mut tokio::io::Stdout, why: String) -> Result<()> {
    let frame = encode(&ServerMsg::Response {
        id: 0,
        result: Err(ProtoError {
            code: ErrorCode::BadRequest,
            message: why,
        }),
    })?;
    stdout.write_all(&frame).await?;
    stdout.flush().await?;
    // Nothing on stderr: the desktop would show `ssh`'s stderr in place of this reason.
    Ok(())
}

/// A stream to the running local server, or to one started here.
async fn upstream(config: &Config) -> Result<(ClientTx, ClientRx, Option<Server>)> {
    if let Some((tx, rx)) = dial(&config.data_dir).await? {
        return Ok((tx, rx, None));
    }
    eprintln!("bunshn-server --stdio: no server running; starting one for this session");
    let server = Server::start(Config {
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        ..config.clone()
    })
    .await?;
    let (tx, rx) = dial(&config.data_dir)
        .await?
        .context("the server started for this session has ended")?;
    Ok((tx, rx, Some(server)))
}

/// A stream to the server that runs on `data_dir`, or `None` without one. Its lock says which: on
/// a busy computer a server can be slow to answer, or still be starting, and a second one could
/// not run beside it.
async fn dial(data_dir: &Path) -> Result<Option<(ClientTx, ClientRx)>> {
    if !data_dir.is_dir() || !bunshn_update::server_holds(data_dir) {
        return Ok(None);
    }
    let answer = async {
        loop {
            // Read again each time: a server that is starting has yet to write it.
            if let Ok(pairing) = bunshn_client::load_pairing(data_dir)
                && let Ok(stream) = bunshn_client::open_quic(&pairing).await
            {
                return stream;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    let stream = tokio::time::timeout(ANSWER, answer).await;
    Ok(Some(stream.context(
        "the Bunshn server on that computer is running but does not answer",
    )?))
}
