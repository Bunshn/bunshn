//! `bunshn-server --stdio`: the protocol over stdin/stdout, for `ssh host bunshn-server --stdio`.
//!
//! SSH has already authenticated the user, so the client's hello token is replaced with the
//! local one. The frames go to the server already running on this machine (found through
//! `pairing.json`), or to one started in this process on a loopback port, which lives as
//! long as the SSH session. Nothing but frames is written to stdout.

use std::{net::SocketAddr, path::Path, time::Duration};

use anyhow::{Context, Result, bail};
use bunshn_client::{ClientRx, ClientTx};
use bunshn_protocol::{ClientMsg, MAX_FRAME, decode, encode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{Config, Server};

const DIAL_TIMEOUT: Duration = Duration::from_secs(3);

/// Proxy stdin/stdout to a local server until either side closes.
pub async fn run(config: Config) -> Result<()> {
    let mut stdin = tokio::io::stdin();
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
    let ClientMsg::Hello {
        protocol_version,
        last_seq,
        ..
    } = decode::<ClientMsg>(&frame)?
    else {
        bail!("expected hello");
    };

    let (mut tx, mut rx, _own) = upstream(&config).await?;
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
    let down = async {
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let n = rx.read_raw(&mut buf).await?;
            if n == 0 {
                return Ok::<_, anyhow::Error>(());
            }
            stdout.write_all(&buf[..n]).await?;
            stdout.flush().await?;
        }
    };
    tokio::select! {
        r = up => r,
        r = down => r,
    }
}

/// A stream to the running local server, or to one started here (returned to keep it alive).
async fn upstream(config: &Config) -> Result<(ClientTx, ClientRx, Option<Server>)> {
    if let Some((tx, rx)) = dial(&config.data_dir).await {
        return Ok((tx, rx, None));
    }
    eprintln!("bunshn-server --stdio: no server running; starting one for this session");
    let server = Server::start(Config {
        addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        ..config.clone()
    })
    .await?;
    let (tx, rx) = dial(&config.data_dir)
        .await
        .context("could not reach the server started for this session")?;
    Ok((tx, rx, Some(server)))
}

async fn dial(data_dir: &Path) -> Option<(ClientTx, ClientRx)> {
    let pairing = bunshn_client::load_pairing(data_dir).ok()?;
    tokio::time::timeout(DIAL_TIMEOUT, bunshn_client::open_quic(&pairing))
        .await
        .ok()?
        .ok()
}
