//! First-run identity: self-signed certificate, random token and `pairing.json`.

use std::{fs, net::SocketAddr, path::Path};

use anyhow::{Context, Result};
use bunshn_client::fingerprint;
use bunshn_protocol::Pairing;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};

pub struct Identity {
    pub cert: CertificateDer<'static>,
    pub key: PrivateKeyDer<'static>,
    pub token: String,
}

/// Load `cert.der`, `key.der` and `token` from `dir`, creating them on first run.
pub fn load_or_create(dir: &Path) -> Result<Identity> {
    let (cert_p, key_p, token_p) = (dir.join("cert.der"), dir.join("key.der"), dir.join("token"));
    if !(cert_p.exists() && key_p.exists()) {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["bunshn".to_owned()])?;
        write_private(&key_p, signing_key.serialized_der())?;
        fs::write(&cert_p, cert.der())?;
    }
    // The local token lives as long as this server run: local clients read it from
    // `pairing.json` at every connect, and it is accepted from this machine only.
    write_private(&token_p, crate::devices::new_token()?.as_bytes())?;
    Ok(Identity {
        cert: CertificateDer::from(fs::read(&cert_p).context("reading cert.der")?),
        key: PrivatePkcs8KeyDer::from(fs::read(&key_p).context("reading key.der")?).into(),
        token: fs::read_to_string(&token_p)?.trim().to_owned(),
    })
}

/// Keep other accounts out of the data folder: it holds every conversation, the token and the
/// MCP tokens.
pub fn protect(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    // Windows does so for a folder in the user's profile. Any other has the rights of its parent,
    // where often everyone may read.
    #[cfg(windows)]
    if !std::env::home_dir().is_some_and(|home| dir.starts_with(home))
        && let Err(e) = owner_only(dir)
    {
        // Not every drive knows rights (exFAT).
        eprintln!(
            "other accounts may be able to read {}: {e:#}",
            dir.display()
        );
    }
    Ok(())
}

/// Leave `dir` and what is in it to this account, the system and administrators.
#[cfg(windows)]
#[allow(clippy::disallowed_methods)]
fn owner_only(dir: &Path) -> Result<()> {
    let icacls = |args: &[String]| {
        let mut cmd = std::process::Command::new("icacls");
        cmd.arg(dir).args(args);
        // It goes through every file in the folder.
        let out = crate::checkpoint::run_with(cmd, None, std::time::Duration::from_secs(300))?;
        anyhow::ensure!(out.ok, "icacls: {}", out.stderr.trim());
        Ok(out.text())
    };
    // Rights marked `(I)` come from the parent.
    if !icacls(&[])?.contains("(I)") {
        return Ok(());
    }
    let (domain, name) = (std::env::var("USERDOMAIN")?, std::env::var("USERNAME")?);
    let full = |who: &str| format!("{who}:(OI)(CI)F");
    icacls(&[
        "/inheritance:r".to_owned(),
        "/grant:r".to_owned(),
        full(&format!("{domain}\\{name}")),
        full("*S-1-5-18"),
        full("*S-1-5-32-544"),
    ])?;
    Ok(())
}

/// Write an owner-only file: created 0600 on Unix, so it is never readable by others, even
/// briefly.
pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        opts.mode(0o600);
        // `mode` applies only on creation: an older file keeps its bits otherwise.
        if path.exists() {
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
    }
    opts.open(path)?.write_all(bytes)?;
    Ok(())
}

pub fn write_pairing(dir: &Path, id: &Identity, addr: SocketAddr) -> Result<Pairing> {
    // Listening on every interface still means a local client dials loopback.
    let addr = match addr.ip() {
        std::net::IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::from(([127, 0, 0, 1], addr.port()))
        }
        std::net::IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, addr.port()))
        }
        _ => addr,
    };
    let pairing = Pairing {
        addr: addr.to_string(),
        cert_sha256: fingerprint(&id.cert),
        token: id.token.as_str().into(),
    };
    write_private(
        &dir.join("pairing.json"),
        &serde_json::to_vec_pretty(&pairing)?,
    )?;
    Ok(pairing)
}

#[cfg(all(test, windows))]
mod tests {
    #[test]
    fn other_accounts_lose_the_folder_and_what_is_in_it() {
        let drive = crate::temp::temp_dir("rights");
        let dir = drive.join("data");
        let file = dir.join("settings.json");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(&file, "").unwrap();
        let icacls = |args: &[&str]| {
            let mut cmd = std::process::Command::new("icacls");
            let out = cmd.arg(&drive).args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).into_owned()
        };
        let everyone = || icacls(&["/findsid", "*S-1-1-0", "/T"]).contains("settings.json");
        icacls(&["/grant", "*S-1-1-0:(OI)(CI)R"]);
        assert!(everyone());
        super::owner_only(&dir).unwrap();
        assert!(!everyone());
        std::fs::write(&file, "still ours").unwrap();
        std::fs::write(dir.join("new"), "").unwrap();
    }
}
