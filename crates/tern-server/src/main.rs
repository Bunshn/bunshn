use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use tern_server::{Config, Server};

const USAGE: &str = "usage: tern-server [--data-dir DIR] [--addr HOST:PORT]";

#[tokio::main]
async fn main() -> Result<()> {
    let mut data_dir =
        tern_client::default_data_dir().context("no platform data dir; pass --data-dir")?;
    let mut addr: SocketAddr = tern_protocol::DEFAULT_ADDR.parse()?;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data_dir = args.next().context(USAGE)?.into(),
            "--addr" => addr = args.next().context(USAGE)?.parse().context("bad --addr")?,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    let server = Server::start(Config {
        data_dir: data_dir.clone(),
        addr,
        claude_bin: None,
        opencode_bin: None,
        codex_bin: None,
        grok_bin: None,
        gh_bin: None,
        github_api: None,
    })
    .await?;
    println!("tern-server listening on udp {}", server.local_addr());
    println!("pairing: {}", data_dir.join("pairing.json").display());
    tokio::signal::ctrl_c().await?;
    server.shutdown().await;
    Ok(())
}
