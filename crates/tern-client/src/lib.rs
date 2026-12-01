//! Runtime-agnostic Tern QUIC client: fingerprint-pinned TLS, token auth, framed messages.
//! Enable the `smol` or `tokio` feature to match the host runtime.

use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use anyhow::{Context, Result, bail};
use quinn::{
    ClientConfig, Connection, Endpoint, RecvStream, SendStream, crypto::rustls::QuicClientConfig,
};
use rustls::{
    DigitallySignedStruct, SignatureScheme,
    client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier},
    crypto::{CryptoProvider, ring},
    pki_types::{CertificateDer, ServerName, UnixTime},
};
use sha2::{Digest, Sha256};
use tern_protocol::{
    ALPN, ClientMsg, PROTOCOL_VERSION, Pairing, ServerMsg, Snapshot, read_frame, write_frame,
};

pub use tern_protocol;

/// Platform data dir shared by the server and the local client (`%APPDATA%\tern` on Windows).
pub fn default_data_dir() -> Option<PathBuf> {
    dirs::data_dir().map(|d| d.join("tern"))
}

/// Read `pairing.json` from `dir`.
pub fn load_pairing(dir: &Path) -> Result<Pairing> {
    let path = dir.join("pairing.json");
    let bytes = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&bytes).context("parsing pairing.json")
}

/// Lowercase hex SHA-256.
pub fn fingerprint(der: &[u8]) -> String {
    Sha256::digest(der)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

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
            Err(rustls::Error::General(
                "server certificate fingerprint mismatch".into(),
            ))
        }
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

fn client_config(cert_sha256: &str) -> Result<ClientConfig> {
    let provider = Arc::new(ring::default_provider());
    let mut tls = rustls::ClientConfig::builder_with_provider(provider.clone())
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .dangerous()
        .with_custom_certificate_verifier(Arc::new(PinnedCert {
            sha256: cert_sha256.to_owned(),
            provider,
        }))
        .with_no_client_auth();
    tls.alpn_protocols = vec![ALPN.to_vec()];
    let mut cfg = ClientConfig::new(Arc::new(QuicClientConfig::try_from(tls)?));
    // Keep-alives every 2s hold an idle connection open, and an 8s idle timeout (the
    // effective one is the lower of both sides') means a server that is gone shows as
    // disconnected within seconds instead of after QUIC's default 30s.
    let mut transport = quinn::TransportConfig::default();
    transport.keep_alive_interval(Some(std::time::Duration::from_secs(2)));
    transport.max_idle_timeout(Some(
        quinn::IdleTimeout::try_from(std::time::Duration::from_secs(8)).expect("8s fits"),
    ));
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
}

pub struct ClientTx {
    send: SendStream,
    // Keep the connection and socket alive for as long as either half is used.
    conn: Connection,
    _endpoint: Endpoint,
}

pub struct ClientRx {
    recv: RecvStream,
}

impl ClientTx {
    pub async fn send(&mut self, msg: &ClientMsg) -> Result<()> {
        write_frame(&mut self.send, msg).await?;
        Ok(())
    }

    pub fn close(&self) {
        self.conn.close(0u32.into(), b"bye");
    }
}

impl ClientRx {
    pub async fn recv(&mut self) -> Result<ServerMsg> {
        Ok(read_frame(&mut self.recv).await?)
    }
}

/// Connect, authenticate and read the `Welcome`. Fails if the pinned fingerprint,
/// token or protocol version is rejected.
pub async fn connect(
    pairing: &Pairing,
    last_seq: Option<u64>,
) -> Result<(ClientTx, ClientRx, Welcome)> {
    let addr: SocketAddr = pairing.addr.parse().context("bad addr in pairing")?;
    let bind: SocketAddr = if addr.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        (std::net::Ipv6Addr::UNSPECIFIED, 0).into()
    };
    let mut endpoint = Endpoint::client(bind)?;
    endpoint.set_default_client_config(client_config(&pairing.cert_sha256)?);
    let conn = endpoint.connect(addr, "tern")?.await.context("handshake")?;
    let (send, recv) = conn.open_bi().await?;
    let mut tx = ClientTx {
        send,
        conn,
        _endpoint: endpoint,
    };
    let mut rx = ClientRx { recv };
    tx.send(&ClientMsg::Hello {
        protocol_version: PROTOCOL_VERSION,
        token: pairing.token.clone(),
        last_seq,
    })
    .await
    .context("sending hello")?;
    match rx.recv().await.context("waiting for welcome")? {
        ServerMsg::Welcome {
            server_version,
            seq,
            snapshot,
            ..
        } => Ok((
            tx,
            rx,
            Welcome {
                server_version,
                seq,
                snapshot,
            },
        )),
        other => bail!("expected Welcome, got {other:?}"),
    }
}
