// The lint on starting programs is for what ships (clippy.toml).
#![cfg_attr(test, allow(clippy::disallowed_methods))]

#[cfg(target_os = "macos")]
mod shell_path;

use std::net::SocketAddr;

use anyhow::{Context, Result, bail};
use bunshn_server::{Config, Server};

const USAGE: &str = "\
usage: bunshn-server [--data-dir DIR] [--addr HOST:PORT] [--stdio] [--owned]
       bunshn-server pair [--data-dir DIR] [--host NAME]
       bunshn-server --version
       bunshn-server mcp [--data-dir DIR]   (started by agent harnesses; needs BUNSHN_MCP_TOKEN)

  --addr     where QUIC listens (default 127.0.0.1:7878, or a free port with a --data-dir of your
             own; 0.0.0.0:7878 for other machines; port 0 is a free one, the same as last time if
             it can)
  --stdio    speak the protocol on stdin/stdout (for `ssh host bunshn-server --stdio`)
  --owned    exit when stdin closes (the desktop that started it has quit)
  pair       print what another machine needs to pair with this server, and a QR code for the
             phone app. --host is the name or IP phones reach this machine by (default: its
             LAN address)";

fn main() -> Result<()> {
    // stderr is `server.log` when the desktop owns this server; always include a backtrace.
    std::panic::set_hook(Box::new(|info| {
        let bt = std::backtrace::Backtrace::force_capture();
        eprintln!("panic: {info}\n{bt}");
    }));
    #[cfg(unix)]
    take_signals();
    #[cfg(windows)]
    win_path::refresh();
    #[cfg(windows)]
    no_error_boxes();
    #[cfg(target_os = "macos")]
    shell_path::refresh();
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(run())
}

/// A program that cannot start, such as one whose console closes under it (0xc0000142) or that
/// lacks a DLL, makes Windows wait for a click on an error box, which no agent can give. With this,
/// it ends with that code at once. Everything the server starts inherits it.
#[cfg(windows)]
fn no_error_boxes() {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        GetErrorMode, SEM_FAILCRITICALERRORS, SetErrorMode,
    };
    // SAFETY: only reads and sets the flags of this process.
    unsafe { SetErrorMode(GetErrorMode() | SEM_FAILCRITICALERRORS) };
}

/// A program starts with the signals blocked that its parent's thread had blocked, and hands that
/// on. On macOS the desktop starts this one from a thread of the system's pool, which blocks nearly
/// all: no end of a child would be noticed (SIGCHLD), and agents would not see a SIGTERM. Before
/// any other thread starts, as those inherit it too.
#[cfg(unix)]
fn take_signals() {
    // SAFETY: `none` is set before it is read and outlives the calls.
    unsafe {
        let mut none: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut none);
        libc::pthread_sigmask(libc::SIG_SETMASK, &none, std::ptr::null_mut());
    }
}

async fn run() -> Result<()> {
    let mut data_dir =
        bunshn_client::default_data_dir().context("no platform data dir; pass --data-dir")?;
    let mut addr: Option<SocketAddr> = None;
    let (mut stdio, mut pair, mut mcp, mut owned) = (false, false, false, false);
    let mut host = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--data-dir" => data_dir = args.next().context(USAGE)?.into(),
            "--addr" => addr = Some(args.next().context(USAGE)?.parse().context("bad --addr")?),
            "--host" => host = Some(args.next().context(USAGE)?),
            "--stdio" => stdio = true,
            "--owned" => owned = true,
            "pair" => pair = true,
            "mcp" => mcp = true,
            // The desktop asks before it installs an update (its `update.rs`).
            "--version" => {
                println!("bunshn-server {}", env!("CARGO_PKG_VERSION"));
                return Ok(());
            }
            "-h" | "--help" => {
                println!("{USAGE}");
                return Ok(());
            }
            other => bail!("unknown argument {other}\n{USAGE}"),
        }
    }
    if pair {
        return print_pairing(&data_dir, host);
    }
    if mcp {
        return bunshn_server::mcp::shim(data_dir).await;
    }
    let config = Config {
        data_dir: data_dir.clone(),
        addr: bunshn_server::port::choose(addr, &data_dir),
        claude_bin: None,
        claude_home: None,
        opencode_bin: None,
        opencode_acp: std::env::var("BUNSHN_OPENCODE_TRANSPORT").is_ok_and(|t| t == "acp"),
        codex_bin: None,
        grok_bin: None,
        antigravity_bin: None,
        forge_clients: Vec::new(),
        github_api: None,
        mcp_bin: None,
        lsp_bin: None,
        timeouts: Default::default(),
    };
    bunshn_server::vault::use_keychain();
    if stdio {
        return bunshn_server::stdio::run(config).await;
    }
    let server = Server::start(config).await?;
    server.set_up_updates(bunshn_server::update::Setup::of_program(owned));
    println!("bunshn-server listening on udp {}", server.local_addr());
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
        r = told_to_end() => r?,
        () = owner_gone => println!("owner closed; shutting down"),
    }
    server.shutdown().await;
    Ok(())
}

/// Off Windows: the system ends this program, or its terminal closes. Its agents would run on.
async fn told_to_end() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        // SAFETY: only reads how the signal is handled; `now` outlives the call.
        let nohup = unsafe {
            let mut now: libc::sigaction = std::mem::zeroed();
            libc::sigaction(libc::SIGHUP, std::ptr::null(), &mut now);
            now.sa_sigaction == libc::SIG_IGN
        };
        let mut term = signal(SignalKind::terminate())?;
        if nohup {
            term.recv().await;
            return Ok(());
        }
        let mut hup = signal(SignalKind::hangup())?;
        tokio::select! {
            _ = term.recv() => Ok(()),
            _ = hup.recv() => Ok(()),
        }
    }
    #[cfg(windows)]
    std::future::pending().await
}

/// The address this machine has on its network: the source address the OS would pick for an
/// outside destination. Connecting a UDP socket sends nothing.
fn lan_ip() -> Option<String> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    s.connect("192.0.2.1:9").ok()?;
    Some(s.local_addr().ok()?.ip().to_string())
}

fn print_pairing(data_dir: &std::path::Path, host: Option<String>) -> Result<()> {
    let p = bunshn_client::load_pairing(data_dir)
        .context("no pairing.json yet; start bunshn-server once first")?;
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
    println!(
        "  Pairing code   {}  (works once, within 5 minutes)",
        bunshn_client::new_pair_code(data_dir)?
    );
    println!("  Certificate    SHA256:{fp}");
    println!();
    let host = host.or_else(lan_ip).unwrap_or_else(|| "HOST".into());
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]") // a bare IPv6 address
    } else {
        host
    };
    // The phone gets a pairing code, never the lasting token.
    let mut code = p.clone();
    code.token = bunshn_client::new_pair_code(data_dir)?.into();
    let link = bunshn_client::pair_link(&format!("{host}:{port}"), &code);
    println!("Pair a phone: scan this in the mobile app (Scan QR code), or paste the link.");
    println!("Pair a desktop with only the link: paste it in Add computer (Add environment).");
    println!("Both work once, within 5 minutes, and point devices at {host}.");
    println!("For another of this machine's addresses, or a name, pass --host:");
    for a in bunshn_client::host_addrs() {
        println!("  --host {:<15}  {}", a.ip, a.name);
    }
    println!();
    match qrcode::QrCode::new(&link) {
        // Light modules drawn as blocks: the code reads dark-on-light on a dark terminal.
        Ok(code) => println!(
            "{}",
            code.render::<qrcode::render::unicode::Dense1x2>()
                .dark_color(qrcode::render::unicode::Dense1x2::Light)
                .light_color(qrcode::render::unicode::Dense1x2::Dark)
                .build()
        ),
        Err(e) => println!("  (no QR code: {e})"),
    }
    println!();
    println!("  {link}");
    println!();
    println!("The desktop shows the certificate it sees; check it matches before pairing.");
    println!("To accept other machines, run the server with --addr 0.0.0.0:{port}.");
    Ok(())
}

/// A terminal keeps the `PATH` it was opened with, so harnesses installed since then are not
/// found when Bunshn starts from it (#1). Before anything runs, add the entries Windows has now
/// (machine, then user) that this process lacks; harness lookups and children see them.
#[cfg(windows)]
mod win_path {
    use std::ffi::{OsStr, OsString};
    use std::ptr::null_mut;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW,
    };

    /// A registry `Path` value, `%VARS%` expanded (`RRF_RT_REG_SZ` takes expanded values).
    fn read(root: HKEY, key: &str) -> Option<String> {
        let w = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (key, name) = (w(key), w("Path"));
        let mut len = 0u32;
        // SAFETY: null-terminated UTF-16 names; the buffer is `len` bytes as RegGetValueW asks.
        unsafe {
            let first = RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                null_mut(),
                &mut len,
            );
            if first != 0 {
                return None;
            }
            // Expansion can need more than the first estimate.
            let mut buf = vec![0u16; len as usize + 2048];
            len = (buf.len() * 2) as u32;
            let r = RegGetValueW(
                root,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr().cast(),
                &mut len,
            );
            if r != 0 {
                return None;
            }
            // The returned length can overshoot after expansion: the value ends at its NUL.
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            Some(String::from_utf16_lossy(&buf[..end]))
        }
    }

    /// `current` plus the entries of `fresh` it lacks (case-insensitive), or `None` if none.
    pub fn merge(current: &OsStr, fresh: &[String]) -> Option<OsString> {
        let mut dirs: Vec<_> = std::env::split_paths(current).collect();
        let before = dirs.len();
        for d in fresh.iter().flat_map(|f| std::env::split_paths(f)) {
            let same = |x: &std::path::PathBuf| x.as_os_str().eq_ignore_ascii_case(d.as_os_str());
            if !d.as_os_str().is_empty() && !dirs.iter().any(same) {
                dirs.push(d);
            }
        }
        (dirs.len() > before)
            .then(|| std::env::join_paths(dirs).ok())
            .flatten()
    }

    pub fn refresh() {
        let fresh: Vec<String> = [
            read(
                HKEY_LOCAL_MACHINE,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            ),
            read(HKEY_CURRENT_USER, "Environment"),
        ]
        .into_iter()
        .flatten()
        .collect();
        let current = std::env::var_os("PATH").unwrap_or_default();
        if let Some(path) = merge(&current, &fresh) {
            // SAFETY: called first thing in `main`, before any other thread exists.
            unsafe { std::env::set_var("PATH", path) };
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn adds_only_missing_entries() {
            let cur = std::ffi::OsString::from(r"C:\a;C:\B");
            let fresh = [r"c:\b;C:\new".to_owned(), r"C:\a;;".to_owned()];
            let merged = super::merge(&cur, &fresh).unwrap();
            assert_eq!(merged, r"C:\a;C:\B;C:\new");
            assert!(super::merge(&cur, &[r"C:\A".to_owned()]).is_none());
            // The real registry reads succeed, expanded and without stray NULs.
            let machine = super::read(
                windows_sys::Win32::System::Registry::HKEY_LOCAL_MACHINE,
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            )
            .unwrap();
            assert!(!machine.contains('\0') && !machine.contains('%'));
            assert!(
                super::read(
                    windows_sys::Win32::System::Registry::HKEY_CURRENT_USER,
                    "Environment"
                )
                .is_some_and(|p| !p.contains('%'))
            );
        }
    }
}
