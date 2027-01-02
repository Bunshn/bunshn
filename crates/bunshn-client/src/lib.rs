//! Runtime-agnostic Bunshn client: QUIC with fingerprint-pinned TLS and token auth, or any
//! byte stream (e.g. `ssh host bunshn-server --stdio`), carrying framed messages.
//! Enable the `smol` or `tokio` feature to match the host runtime.

#![forbid(unsafe_code)]

pub mod aloud;
pub mod asks;
pub mod automations;
pub mod choices;
pub mod complete;
pub mod edit;
pub mod figures;
pub mod find;
pub mod goals;
pub mod helpers;
pub mod here;
pub mod layout;
pub mod limits;
pub mod look;
pub mod nav;
pub mod notes;
pub mod outbox;
pub mod pulls;
pub mod questions;
pub mod reports;
pub mod review;
pub mod scratch;
pub mod script;
pub mod server_update;
pub mod skills;
pub mod turn;
pub mod unsent;
pub mod widgets;
pub mod words;
pub mod workers;

use std::{
    net::{SocketAddr, ToSocketAddrs},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use bunshn_protocol::{
    ALPN, ClientMsg, PROTOCOL_VERSION, Pairing, Secret, ServerMsg, Snapshot, Unsent, UpdateAsk,
    UpdateState, close, write_frame,
};
use futures_lite::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use quinn::{ClientConfig, Connection, Endpoint, crypto::rustls::QuicClientConfig};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};

pub use bunshn_protocol;

/// Platform data dir shared by the server and the local client (`%APPDATA%\bunshn` on Windows).
pub fn default_data_dir() -> Option<PathBuf> {
    let home = std::env::home_dir;
    let base = if cfg!(windows) {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home().map(|h| h.join("Library/Application Support"))
    } else {
        std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| home().map(|h| h.join(".local/share")))
    };
    base.map(|d| d.join("bunshn"))
}

/// Whether `dir` is where the Bunshn that people install keeps its data.
pub fn is_default_data_dir(dir: &Path) -> bool {
    let real = |d: &Path| d.canonicalize().unwrap_or_else(|_| d.to_path_buf());
    default_data_dir().is_some_and(|d| real(&d) == real(dir))
}

/// Read `pairing.json` from `dir`.
pub fn load_pairing(dir: &Path) -> Result<Pairing> {
    let path = dir.join("pairing.json");
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).context("parsing pairing.json")
}

/// The one-line form of a pairing, for clients that take it by paste (the phone app):
/// `bunshn://pair?addr=HOST:PORT&fp=<cert sha256>&token=<token>`. `addr` replaces the
/// pairing's own address, which is loopback in the server's `pairing.json`.
pub fn pair_link(addr: &str, p: &Pairing) -> String {
    format!(
        "bunshn://pair?addr={addr}&fp={}&token={}",
        p.cert_sha256, p.token.0
    )
}

/// How long a pairing code lasts.
pub const PAIR_CODE_TTL: std::time::Duration = std::time::Duration::from_secs(300);

/// Pairing codes wait in this file of the server's data dir, one `code expiry` per line
/// (expiry in Unix seconds). Whoever shows a code writes it (`bunshn-server pair`, the
/// desktop); the server reads the file when a hello brings a code.
const PAIR_CODES: &str = "pair-codes";

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The codes that have not expired.
fn pair_codes(dir: &Path) -> Vec<(String, u64)> {
    let now = unix_now();
    std::fs::read_to_string(dir.join(PAIR_CODES))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (code, expiry) = line.split_once(' ')?;
            Some((code.to_owned(), expiry.parse().ok()?))
        })
        .filter(|(_, expiry)| *expiry > now)
        .collect()
}

/// Owner-only, like the token: a code is a password while it lasts.
fn owner_only(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
    opts.open(path)
}

/// Read, `edit` and save the codes while holding a lock on `pair-codes.lock`, so a
/// concurrent edit, in this process or another (the desktop, `bunshn-server pair`), never
/// works from a stale copy. `edit` says whether to save; the answer is whether it saved.
/// The file is replaced by a rename, so a crash mid-write leaves the old one whole.
fn edit_pair_codes(
    dir: &Path,
    edit: impl FnOnce(&mut Vec<(String, u64)>) -> bool,
) -> std::io::Result<bool> {
    use std::io::Write as _;
    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("pair-codes.lock"))?;
    lock.lock()?;
    let mut codes = pair_codes(dir);
    if !edit(&mut codes) {
        return Ok(false);
    }
    let text: String = codes.iter().map(|(c, at)| format!("{c} {at}\n")).collect();
    let tmp = dir.join("pair-codes.tmp");
    owner_only(&tmp)?.write_all(text.as_bytes())?;
    std::fs::rename(&tmp, dir.join(PAIR_CODES))?;
    Ok(true)
}

/// `n` bytes from the system's secure random source, as hex.
pub fn random_hex(n: usize) -> Result<String> {
    let mut bytes = vec![0u8; n];
    ring_provider()
        .secure_random
        .fill(&mut bytes)
        .map_err(|_| anyhow::anyhow!("no random numbers"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// A new pairing code for the server whose data dir is `dir`: valid for `PAIR_CODE_TTL` and
/// for one connection. It goes into a `pair_link` in place of the token.
pub fn new_pair_code(dir: &Path) -> Result<String> {
    let code = format!("{}{}", bunshn_protocol::PAIR_CODE_PREFIX, random_hex(16)?);
    let expiry = unix_now() + PAIR_CODE_TTL.as_secs();
    edit_pair_codes(dir, |codes| {
        codes.push((code.clone(), expiry));
        true
    })
    .context("saving the pairing code")?;
    Ok(code)
}

/// Use up `code` (the server, at a hello): true once, while the code is valid.
pub fn take_pair_code(dir: &Path, code: &str) -> bool {
    // Compared in time that does not depend on where they first differ.
    let same = |a: &str| {
        a.len() == code.len() && a.bytes().zip(code.bytes()).fold(0, |d, (x, y)| d | (x ^ y)) == 0
    };
    // A code that cannot be struck off could be used twice: refuse it.
    edit_pair_codes(dir, |codes| {
        let Some(i) = codes.iter().position(|(c, _)| same(c)) else {
            return false;
        };
        codes.remove(i);
        true
    })
    .unwrap_or(false)
}

/// An address another device may reach this machine by.
#[cfg(feature = "hosts")]
#[derive(Clone, Debug, PartialEq)]
pub struct HostAddr {
    /// The network it is on: "Tailscale", or the interface's own name ("Wi-Fi", "eth0").
    pub name: String,
    pub ip: std::net::Ipv4Addr,
}

/// Tailscale gives every device an address in 100.64.0.0/10.
#[cfg(feature = "hosts")]
fn tailscale(ip: std::net::Ipv4Addr) -> bool {
    ip.octets()[0] == 100 && ip.octets()[1] & 0xc0 == 64
}

/// This machine's IPv4 addresses on its networks, Tailscale first. Loopback and
/// self-assigned (169.254) addresses are left out.
#[cfg(feature = "hosts")]
pub fn host_addrs() -> Vec<HostAddr> {
    let mut out: Vec<HostAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() && !ip.is_link_local() => {
                let name = if tailscale(ip) {
                    "Tailscale".into()
                } else {
                    i.name
                };
                Some(HostAddr { name, ip })
            }
            _ => None,
        })
        .collect();
    out.sort_by_key(|a| !tailscale(a.ip)); // stable: the rest keep the system's order
    out.dedup();
    out
}

/// Read a `pair_link`. Values are taken as they are: addresses, hex and tokens need no
/// escaping. Refuses missing, empty or repeated keys and an `fp` that is not 64 hex digits.
pub fn parse_pair_link(link: &str) -> Result<Pairing> {
    let Some(query) = link.trim().strip_prefix("bunshn://pair?") else {
        bail!("invalid pair link: it must start with bunshn://pair?");
    };
    let get = |key: &str| -> Result<String> {
        let mut found = query
            .split('&')
            .filter_map(|kv| kv.strip_prefix(key)?.strip_prefix('='));
        match (found.next(), found.next()) {
            (Some(v), None) if !v.is_empty() => Ok(v.to_owned()),
            (Some(_), Some(_)) => bail!("invalid pair link: `{key}` appears more than once"),
            _ => bail!("invalid pair link: `{key}` is missing"),
        }
    };
    let fp = get("fp")?;
    if fp.len() != 64 || !fp.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid pair link: `fp` must be 64 hex digits");
    }
    Ok(Pairing {
        addr: get("addr")?,
        cert_sha256: fp.to_ascii_lowercase(),
        token: Secret(get("token")?),
    })
}

/// Lowercase hex SHA-256.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn verify12(
    p: &CryptoProvider,
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls12_signature(message, cert, dss, &p.signature_verification_algorithms)
}

fn verify13(
    p: &CryptoProvider,
    message: &[u8],
    cert: &CertificateDer<'_>,
    dss: &DigitallySignedStruct,
) -> Result<HandshakeSignatureValid, rustls::Error> {
    rustls::crypto::verify_tls13_signature(message, cert, dss, &p.signature_verification_algorithms)
}

/// What `PinnedCert` fails with; quinn gives it on as text.
const OTHER_CERT: &str = "server certificate fingerprint mismatch";

#[derive(Debug)]
struct PinnedCert {
    sha256: String,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for PinnedCert {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        if fingerprint(end_entity).eq_ignore_ascii_case(&self.sha256) {
            Ok(ServerCertVerified::assertion())
        } else {
            Err(rustls::Error::General(OTHER_CERT.into()))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify12(&self.provider, message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify13(&self.provider, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// Accepts any certificate (its handshake signature still has to check out) and remembers
/// its fingerprint, to show the user before it is pinned.
#[derive(Debug)]
struct SeenCert {
    seen: std::sync::Mutex<Option<String>>,
    provider: Arc<CryptoProvider>,
}

impl ServerCertVerifier for SeenCert {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        *self.seen.lock().unwrap_or_else(|e| e.into_inner()) = Some(fingerprint(end_entity));
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify12(&self.provider, message, cert, dss)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify13(&self.provider, message, cert, dss)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

// shortcut: ring has no post-quantum key exchange (deprecated in rustls 0.23.48); move to aws-lc-rs if that matters.
#[allow(deprecated)]
fn ring_provider() -> CryptoProvider {
    ring::default_provider()
}

/// How often an idle connection says it is there, and how long without a word means the other
/// end is gone (the lower of both sides' counts; the server's is QUIC's default, 30s).
#[derive(Debug, Clone, Copy)]
pub struct Patience {
    pub keep_alive: Duration,
    pub idle: Duration,
}

impl Default for Patience {
    /// The desktop's: a server that is gone shows as disconnected within seconds.
    fn default() -> Self {
        Patience {
            keep_alive: Duration::from_secs(2),
            idle: Duration::from_secs(8),
        }
    }
}

impl Patience {
    /// The phone's: it spares the battery and outlives a short sleep.
    pub const PHONE: Patience = Patience {
        keep_alive: Duration::from_secs(15),
        idle: Duration::from_secs(30),
    };
}

fn client_config(
    verifier: Arc<dyn ServerCertVerifier>,
    patience: Patience,
) -> Result<ClientConfig> {
    let provider = Arc::new(ring_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut cfg = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(patience.keep_alive));
    transport.max_idle_timeout(Some(patience.idle.try_into()?));
    cfg.transport_config(Arc::new(transport));
    Ok(cfg)
}

/// Handshake result from the server's `Welcome`.
#[derive(Debug, Clone)]
pub struct Welcome {
    pub server_version: String,
    pub seq: u64,
    /// `None` means missed events follow as `Event` frames.
    pub snapshot: Option<Snapshot>,
    /// Every message box's unsent text on this server.
    pub unsent: Vec<Unsent>,
}

type Writer = Box<dyn AsyncWrite + Send + Unpin>;
type Reader = Box<dyn AsyncRead + Send + Unpin>;

/// What keeps a transport alive: the QUIC connection and its socket, or e.g. an `ssh` child.
enum Keep {
    Quic(Connection, #[allow(dead_code)] Endpoint),
    Other(#[allow(dead_code)] Box<dyn std::any::Any + Send>),
}

pub struct ClientTx {
    send: Writer,
    keep: Keep,
}

pub struct ClientRx {
    recv: Reader,
}

impl ClientTx {
    pub async fn send(&mut self, msg: &ClientMsg) -> Result<()> {
        write_frame(&mut self.send, msg).await?;
        Ok(())
    }

    /// Write bytes as they are (for proxies that forward frames).
    pub async fn write_raw(&mut self, bytes: &[u8]) -> Result<()> {
        self.send.write_all(bytes).await?;
        self.send.flush().await?;
        Ok(())
    }

    /// The datagrams that have come in over QUIC, the other end's acknowledgements included;
    /// 0 over anything else.
    pub fn received(&self) -> u64 {
        match &self.keep {
            Keep::Quic(conn, _) => conn.stats().udp_rx.datagrams,
            Keep::Other(_) => 0,
        }
    }

    pub fn close(&self) {
        if let Keep::Quic(conn, _) = &self.keep {
            conn.close(0u32.into(), b"bye");
        }
    }

    /// Why the server closed the QUIC connection, in words, if it did.
    pub fn close_reason(&self) -> Option<String> {
        self.closed().map(|why| why.to_string())
    }

    /// Whether the server closed because it could not read the first message.
    fn bad_hello(&self) -> bool {
        matches!(&self.keep, Keep::Quic(conn, _) if matches!(
            conn.close_reason(),
            Some(quinn::ConnectionError::ApplicationClosed(c))
                if c.error_code.into_inner() == u64::from(close::BAD_HELLO)
        ))
    }

    /// Why the server closed the connection: `Refused`, `Unauthorized` or something else.
    fn closed(&self) -> Option<anyhow::Error> {
        let Keep::Quic(conn, _) = &self.keep else {
            return None;
        };
        match conn.close_reason()? {
            quinn::ConnectionError::ApplicationClosed(c) => {
                let reason = String::from_utf8_lossy(&c.reason);
                Some(
                    match u32::try_from(c.error_code.into_inner()).unwrap_or(u32::MAX) {
                        close::UNAUTHORIZED => Unauthorized.into(),
                        // Servers before protocol 3 give no version in the reason.
                        close::VERSION_MISMATCH if reason.starts_with("Server speaks") => {
                            Refused(reason.into_owned()).into()
                        }
                        close::VERSION_MISMATCH => Refused(format!(
                            "Server speaks another protocol, this app {PROTOCOL_VERSION}: \
                             update bunshn-server"
                        ))
                        .into(),
                        _ => anyhow!("{reason}"),
                    },
                )
            }
            e => Some(anyhow!("{e}")),
        }
    }
}

/// The server does not know this client's token, or no longer: only pairing again helps.
#[derive(Debug)]
pub struct Unauthorized;

impl std::fmt::Display for Unauthorized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the server rejected the pairing token")
    }
}

impl std::error::Error for Unauthorized {}

/// The server has another certificate than the paired one: Bunshn was installed again, or
/// another computer has the address now. Only pairing again helps.
#[derive(Debug)]
pub struct OtherServer;

impl std::fmt::Display for OtherServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(OTHER_CERT)
    }
}

impl std::error::Error for OtherServer {}

/// The server refused this client for good: another protocol version.
/// Reconnecting the same way fails the same way, so callers should back off.
#[derive(Debug)]
pub struct Refused(pub String);

impl Refused {
    /// The server is newer than this app, so the app is the one to update.
    pub fn app_is_old(&self) -> bool {
        self.0.ends_with("update this app")
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

impl ClientRx {
    pub async fn recv(&mut self) -> Result<ServerMsg> {
        loop {
            let payload = bunshn_protocol::read_payload(&mut self.recv).await?;
            match bunshn_protocol::decode_payload(&payload) {
                Ok(msg) => return Ok(msg),
                // A newer server's message (an appended variant or field) this build cannot
                // read. A reply still ends its request; anything else is skipped: failing would
                // reconnect, replay the same message and fail again for ever.
                Err(e) => match bunshn_protocol::response_id(&payload) {
                    Some(id) => {
                        return Ok(ServerMsg::Response {
                            id,
                            result: Err(bunshn_protocol::ProtoError {
                                code: bunshn_protocol::ErrorCode::Internal,
                                message: "the server's reply is from a newer Bunshn".into(),
                            }),
                        });
                    }
                    None => eprintln!("skipped a server message this client cannot read: {e}"),
                },
            }
        }
    }

    /// Read whatever bytes arrive next; 0 means the stream ended.
    pub async fn read_raw(&mut self, buf: &mut [u8]) -> Result<usize> {
        Ok(self.recv.read(buf).await?)
    }
}

/// Wrap any byte stream pair (e.g. the pipes of `ssh host bunshn-server --stdio`). `keep` is
/// held until the transmit half is dropped.
pub fn from_stream(
    reader: impl AsyncRead + Send + Unpin + 'static,
    writer: impl AsyncWrite + Send + Unpin + 'static,
    keep: impl std::any::Any + Send,
) -> (ClientTx, ClientRx) {
    (
        ClientTx {
            send: Box::new(writer),
            keep: Keep::Other(Box::new(keep)),
        },
        ClientRx {
            recv: Box::new(reader),
        },
    )
}

/// Resolve `host:port` (names too). IPv4 first: bunshn-server listens on IPv4 by default, and
/// `localhost` often resolves to `::1` first. Blocks on DNS.
fn resolve(addr: &str) -> Result<SocketAddr> {
    let all: Vec<SocketAddr> = addr
        .to_socket_addrs()
        .with_context(|| format!("resolving {addr}"))?
        .collect();
    all.iter()
        .find(|a| a.is_ipv4())
        .or(all.first())
        .copied()
        .with_context(|| format!("no address for {addr}"))
}

fn endpoint_for(addr: SocketAddr) -> Result<Endpoint> {
    let bind: SocketAddr = if addr.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    Ok(Endpoint::client(bind)?)
}

/// Open the QUIC stream to a paired server, without the hello.
pub async fn open_quic(pairing: &Pairing) -> Result<(ClientTx, ClientRx)> {
    open_quic_with(pairing, Patience::default()).await
}

async fn open_quic_with(pairing: &Pairing, patience: Patience) -> Result<(ClientTx, ClientRx)> {
    let addr = resolve(&pairing.addr)?;
    let mut endpoint = endpoint_for(addr)?;
    let cert = Arc::new(PinnedCert {
        sha256: pairing.cert_sha256.clone(),
        provider: Arc::new(ring_provider()),
    });
    endpoint.set_default_client_config(client_config(cert, patience)?);
    let conn = match endpoint.connect(addr, "bunshn")?.await {
        Err(quinn::ConnectionError::TransportError(e)) if e.reason.contains(OTHER_CERT) => {
            return Err(OtherServer.into());
        }
        conn => conn.context("handshake")?,
    };
    let (send, recv) = conn.open_bi().await?;
    Ok((
        ClientTx {
            send: Box::new(send),
            keep: Keep::Quic(conn, endpoint),
        },
        ClientRx {
            recv: Box::new(recv),
        },
    ))
}

/// The server was released before `ClientMsg::Update`: it has to be updated on its computer.
#[derive(Debug)]
pub struct TooOld;

impl std::fmt::Display for TooOld {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("that server is too old to be updated from here: update it on that computer")
    }
}

impl std::error::Error for TooOld {}

/// Whether `ssh`'s stderr shows that the program at the other end could not read
/// `ClientMsg::Update`: an older `bunshn-server --stdio`, or an older server behind a newer one.
pub fn too_old_over_ssh(stderr: &str) -> bool {
    stderr.contains("Error: codec:") || stderr.contains("expected hello")
}

/// Send `ClientMsg::Update` as the only message of a connection just opened, and read the answer.
/// `TooOld` and `Unauthorized` are told apart.
pub async fn ask_update(
    tx: &mut ClientTx,
    rx: &mut ClientRx,
    token: &str,
    ask: UpdateAsk,
) -> Result<UpdateState> {
    let token = Secret(token.to_owned());
    let sent = tx.send(&ClientMsg::Update { token, ask }).await;
    let answer = match sent {
        Ok(()) => rx.recv().await,
        Err(e) => Err(e),
    };
    match answer {
        Ok(ServerMsg::Update(state)) => Ok(state),
        Ok(ServerMsg::Response { result: Err(e), .. }) => bail!("{}", e.message),
        Ok(_) => bail!("the server did not answer the question"),
        Err(_) if tx.bad_hello() => Err(TooOld.into()),
        Err(e) => Err(tx.closed().unwrap_or(e)),
    }
}

/// Ask which token to present next time (`Request::PairToken`), right after a handshake
/// and before any other request: a pairing code becomes this device's token, an old token
/// a fresh one. Events that arrive meanwhile are skipped, so use it on a connection that is
/// only being tried.
pub async fn pair_token(tx: &mut ClientTx, rx: &mut ClientRx) -> Result<String> {
    use bunshn_protocol::{Request, Response};
    let req = Request::PairToken;
    tx.send(&ClientMsg::Request { id: 0, req }).await?;
    loop {
        match rx.recv().await? {
            ServerMsg::Response { id: 0, result } => match result {
                Ok(Response::Text(token)) => return Ok(token),
                other => bail!("the server did not give a token: {other:?}"),
            },
            _ => continue,
        }
    }
}

/// Send the hello and read the `Welcome`.
pub async fn handshake(
    tx: &mut ClientTx,
    rx: &mut ClientRx,
    token: &str,
    last_seq: Option<u64>,
) -> Result<Welcome> {
    let res = async {
        tx.send(&ClientMsg::Hello {
            protocol_version: PROTOCOL_VERSION,
            token: Secret(token.to_owned()),
            last_seq,
        })
        .await
        .context("sending hello")?;
        // Not `rx.recv()`: it skips what it cannot read, and the handshake would then wait for
        // a Welcome that never comes.
        let payload = bunshn_protocol::read_payload(&mut rx.recv)
            .await
            .context("waiting for welcome")?;
        let msg = match bunshn_protocol::decode_payload::<ServerMsg>(&payload) {
            Ok(msg) => msg,
            Err(e) => match bunshn_protocol::welcome_protocol(&payload) {
                Some(v) if v != PROTOCOL_VERSION => {
                    return Err(
                        Refused(bunshn_protocol::version_mismatch(v, PROTOCOL_VERSION)).into(),
                    );
                }
                Some(_) => {
                    bail!("the server's welcome is from a newer Bunshn: update this app ({e})")
                }
                None => return Err(e).context("reading welcome"),
            },
        };
        match msg {
            ServerMsg::Welcome {
                server_version,
                protocol_version,
                seq,
                snapshot,
                unsent,
            } => {
                if protocol_version != PROTOCOL_VERSION {
                    return Err(Refused(bunshn_protocol::version_mismatch(
                        protocol_version,
                        PROTOCOL_VERSION,
                    ))
                    .into());
                }
                Ok(Welcome {
                    server_version,
                    seq,
                    snapshot,
                    unsent,
                })
            }
            // A refusal sent in place of the Welcome (`bunshn-server --stdio`).
            ServerMsg::Response { result: Err(e), .. } => Err(Refused(e.message).into()),
            other => bail!("expected Welcome, got {other:?}"),
        }
    }
    .await;
    match (res, tx.closed()) {
        (Err(_), Some(why)) => Err(why),
        (res, _) => res,
    }
}

/// Connect, authenticate and read the `Welcome`. Fails if the pinned fingerprint,
/// token or protocol version is rejected.
pub async fn connect(
    pairing: &Pairing,
    last_seq: Option<u64>,
) -> Result<(ClientTx, ClientRx, Welcome)> {
    connect_with(pairing, last_seq, Patience::default()).await
}

/// [`connect`], with other timings than the desktop's.
pub async fn connect_with(
    pairing: &Pairing,
    last_seq: Option<u64>,
    patience: Patience,
) -> Result<(ClientTx, ClientRx, Welcome)> {
    let (mut tx, mut rx) = open_quic_with(pairing, patience).await?;
    let welcome = handshake(&mut tx, &mut rx, &pairing.token.0, last_seq).await?;
    Ok((tx, rx, welcome))
}

/// The certificate fingerprint the server at `addr` presents. Only the TLS handshake runs;
/// the caller shows the fingerprint so the user can compare it with `bunshn-server pair` on
/// that machine, then pins it.
pub async fn probe(addr: &str) -> Result<String> {
    let sock = resolve(addr)?;
    let mut endpoint = endpoint_for(sock)?;
    let seen = Arc::new(SeenCert {
        seen: Default::default(),
        provider: Arc::new(ring_provider()),
    });
    endpoint.set_default_client_config(client_config(seen.clone(), Patience::default())?);
    let conn = endpoint
        .connect(sock, "bunshn")?
        .await
        .context("no bunshn-server answered")?;
    conn.close(0u32.into(), b"probe");
    let fp = seen.seen.lock().unwrap_or_else(|e| e.into_inner()).take();
    fp.context("server sent no certificate")
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{ServerMsg, encode};

    #[test]
    fn a_pair_code_works_once_and_only_while_fresh() {
        let dir = std::env::temp_dir().join(format!("bunshn-codes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let code = super::new_pair_code(&dir).unwrap();
        let other = super::new_pair_code(&dir).unwrap();
        assert!(code.starts_with(bunshn_protocol::PAIR_CODE_PREFIX) && code != other);
        assert!(!super::take_pair_code(&dir, "pair-wrong"));
        assert!(super::take_pair_code(&dir, &code));
        assert!(!super::take_pair_code(&dir, &code), "a code works once");
        assert!(
            super::take_pair_code(&dir, &other),
            "the other code is kept"
        );
        let stale = format!("pair-old {}\n", super::unix_now() - 1);
        std::fs::write(dir.join(super::PAIR_CODES), stale).unwrap();
        assert!(!super::take_pair_code(&dir, "pair-old"), "expired");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Many writers at once, as the desktop, `bunshn-server pair` and hellos can be: no code
    /// is lost or brought back, and one code lets in exactly one of its racing hellos.
    #[test]
    fn concurrent_codes_are_kept_and_taken_once() {
        let dir = std::env::temp_dir().join(format!("bunshn-race-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let made: Vec<String> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..16)
                .map(|_| s.spawn(|| super::new_pair_code(&dir).unwrap()))
                .collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        let racing = &made[0];
        let wins = std::thread::scope(|s| {
            let hs: Vec<_> = (0..16)
                .map(|_| s.spawn(|| super::take_pair_code(&dir, racing)))
                .collect();
            hs.into_iter()
                .map(|h| h.join().unwrap())
                .filter(|&w| w)
                .count()
        });
        assert_eq!(wins, 1);
        for code in &made[1..] {
            assert!(super::take_pair_code(&dir, code), "every code was saved");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(feature = "hosts")]
    #[test]
    fn tailscale_addresses_are_recognised() {
        assert!(super::tailscale([100, 64, 0, 1].into()));
        assert!(super::tailscale([100, 127, 255, 254].into()));
        assert!(!super::tailscale([100, 128, 0, 1].into()));
        assert!(!super::tailscale([192, 168, 1, 20].into()));
        assert!(super::host_addrs().iter().all(|a| !a.ip.is_loopback()));
    }

    /// The token's type is not seen in `pairing.json`.
    #[test]
    fn pairing_json_is_as_it_was() {
        let was = r#"{"addr":"a:1","cert_sha256":"ff","token":"t"}"#;
        let p: super::Pairing = serde_json::from_str(was).unwrap();
        assert_eq!(p.token, "t".into());
        assert_eq!(serde_json::to_string(&p).unwrap(), was);
        assert!(!format!("{p:?}").contains("\"t\""));
    }

    #[test]
    fn pair_link_round_trips() {
        let p = super::Pairing {
            addr: "127.0.0.1:7878".into(),
            cert_sha256: FP.into(),
            token: super::Secret("t0k-en_".into()),
        };
        let link = super::pair_link("devbox.ts.net:7878", &p);
        let back = super::parse_pair_link(&format!(
            "  {link}
"
        ))
        .unwrap();
        assert_eq!(back.addr, "devbox.ts.net:7878");
        assert_eq!((back.cert_sha256, back.token), (p.cert_sha256, p.token));
        assert!(super::parse_pair_link(&format!("bunshn://pair?addr=a&fp={FP}")).is_err());
        assert!(super::parse_pair_link("https://example.com").is_err());
    }

    const FP: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn pair_link_refuses_bad_fp_and_repeated_keys() {
        let err = |link: &str| super::parse_pair_link(link).unwrap_err().to_string();
        let e = err("bunshn://pair?addr=a&fp=ab12&token=t");
        assert!(
            e.contains("invalid pair link") && e.contains("64 hex"),
            "{e}"
        );
        let e = err(&format!("bunshn://pair?addr=a&fp={}g&token=t", &FP[1..]));
        assert!(e.contains("64 hex"), "{e}");
        let e = err(&format!("bunshn://pair?addr=a&fp={FP}&token=t&addr=evil:1"));
        assert!(
            e.contains("invalid pair link") && e.contains("more than once"),
            "{e}"
        );
        let ok = super::parse_pair_link(&format!(
            "bunshn://pair?addr=a&fp={}&token=t",
            FP.to_uppercase()
        ))
        .unwrap();
        assert_eq!(ok.cert_sha256, FP);
    }

    #[test]
    fn unreadable_messages_are_skipped() {
        // An ephemeral event that was appended after this build, as `RunDefaults` is for an
        // older app: the second byte is a variant nobody has.
        let event = |e| encode(&ServerMsg::Ephemeral(e)).unwrap();
        let tag = event(bunshn_protocol::EphemeralEvent::ListsSkills)[4];
        let unknown = [2, 0, 0, 0, tag, 0x7f];
        // A frame whose variant index this build does not know, then a readable one.
        let mut bytes = vec![2, 0, 0, 0, 0x7f, 0x00];
        bytes.extend(unknown);
        bytes.extend(
            encode(&ServerMsg::Ephemeral(
                bunshn_protocol::EphemeralEvent::TextDelta {
                    thread_id: bunshn_protocol::ThreadId("t".into()),
                    message_id: "m".into(),
                    text: "hi".into(),
                },
            ))
            .unwrap(),
        );
        let (_tx, mut rx) = super::from_stream(
            futures_lite::io::Cursor::new(bytes),
            futures_lite::io::sink(),
            (),
        );
        let msg = futures_lite::future::block_on(rx.recv()).unwrap();
        assert!(matches!(msg, ServerMsg::Ephemeral(_)));
    }

    /// Run the handshake against canned server bytes.
    fn handshake_with(bytes: Vec<u8>) -> anyhow::Result<super::Welcome> {
        let (mut tx, mut rx) = super::from_stream(
            futures_lite::io::Cursor::new(bytes),
            futures_lite::io::sink(),
            (),
        );
        futures_lite::future::block_on(super::handshake(&mut tx, &mut rx, "", None))
    }

    #[test]
    fn version_refusals_name_both_versions() {
        let p = bunshn_protocol::PROTOCOL_VERSION;
        // A newer server's Welcome this build cannot read in full. Variant 0, "9.9.9", protocol, seq 7, Some(snapshot) of bytes that do not decode.
        let mut payload = vec![0, 5];
        payload.extend(b"9.9.9");
        payload.extend([p as u8 + 1, 7, 1, 0xff]);
        let mut bytes = (payload.len() as u32).to_le_bytes().to_vec();
        bytes.extend(payload);
        let e = handshake_with(bytes).unwrap_err();
        let old = |e: &anyhow::Error| e.downcast_ref().map(super::Refused::app_is_old);
        assert_eq!(old(&e), Some(true), "{e:#}");
        assert_eq!(
            e.to_string(),
            format!(
                "Server speaks protocol {}, this app {p}: update this app",
                p + 1
            )
        );

        // The `--stdio` proxy's refusal frame.
        let why = bunshn_protocol::version_mismatch(p - 1, p);
        let bytes = encode(&ServerMsg::Response {
            id: 0,
            result: Err(bunshn_protocol::ProtoError {
                code: bunshn_protocol::ErrorCode::BadRequest,
                message: why.clone(),
            }),
        })
        .unwrap();
        let e = handshake_with(bytes).unwrap_err();
        assert_eq!(old(&e), Some(false));
        assert_eq!(e.to_string(), why);
        assert!(why.ends_with("update bunshn-server"), "{why}");
    }
}
