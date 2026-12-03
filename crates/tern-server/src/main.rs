use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use tern_server::{Config, Server};

const USAGE: &str = "\
usage: tern-server [--data-dir DIR] [--addr HOST:PORT] [--stdio] [--owned]
       tern-server pair [--data-dir DIR]
       tern-server mcp [--data-dir DIR]   (started by agent harnesses; needs TERN_MCP_TOKEN)

  --addr     where QUIC listens (default 127.0.0.1:7878; 0.0.0.0:7878 for other machines)
  --stdio    speak the protocol on stdin/stdout (for `ssh host tern-server --stdio`)
  --owned    exit when stdin closes (the desktop that started it has quit)
  pair       print what a desktop on another machine needs to pair with this server";

#[tokio::main]
async fn main() -> Result<()> {
    let mut data_dir =
        tern_client::default_data_dir().context("no platform data dir; pass --data-dir")?;
    let mut addr: SocketAddr = tern_protocol::DEFAULT_ADDR.parse()?;
    let (mut stdio, mut pair, mut mcp, mut owned) = (false, false, false, false);
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data_dir = args.next().context(USAGE)?.into(),
            "--addr" => addr = args.next().context(USAGE)?.parse().context("bad --addr")?,
            "--stdio" => stdio = true,
            "--owned" => owned = true,
            "pair" => pair = true,
            "mcp" => mcp = true,
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if pair {
        return print_pairing(&data_dir);
    }
    if mcp {
        return tern_server::mcp::shim(data_dir).await;
    }
    let config = Config {
        data_dir: data_dir.clone(),
        addr,
        claude_bin: None,
        opencode_bin: None,
        opencode_acp: std::env::var("TERN_OPENCODE_TRANSPORT").is_ok_and(|t| t == "acp"),
        codex_bin: None,
        grok_bin: None,
        gh_bin: None,
        github_api: None,
        mcp_bin: None,
        lsp_bin: None,
    };
    if stdio {
        return tern_server::stdio::run(config).await;
    }
    let server = Server::start(config).await?;
    println!("tern-server listening on udp {}", server.local_addr());
    println!("pairing: {}", data_dir.join("pairing.json").display());
    // An owned server lives as long as the desktop holding its stdin.
    let owner_gone = async {
        if !owned {
            return std::future::pending().await;
        }
        let mut stdin = tokio::io::stdin();
        let mut buf = [0u8; 64];
        while let Ok(n) = tokio::io::AsyncReadExt::read(&mut stdin, &mut buf).await {
            if n == 0 {
                break;
            }
        }
    };
    tokio::select! {
        r = tokio::signal::ctrl_c() => r?,
        () = owner_gone => println!("owner closed; shutting down"),
    }
    server.shutdown().await;
    Ok(())
}

fn print_pairing(data_dir: &std::path::Path) -> Result<()> {
    let p = tern_client::load_pairing(data_dir)
        .context("no pairing.json yet; start tern-server once first")?;
    let port = p.addr.rsplit(':').next().unwrap_or("7878");
    let fp = p
        .cert_sha256
        .as_bytes()
        .chunks(2)
        .map(|c| std::str::from_utf8(c).unwrap_or("??"))
        .collect::<Vec<_>>()
        .join(":");
    println!("Pair a desktop with this server:");
    println!(
        "  Address        <this machine's name or IP>:{port}  (listening on {})",
        p.addr
    );
    println!("  Pairing token  {}", p.token);
    println!("  Certificate    SHA256:{fp}");
    println!();
    println!("The desktop shows the certificate it sees; check it matches before pairing.");
    println!("To accept other machines, run the server with --addr 0.0.0.0:{port}.");
    Ok(())
}
