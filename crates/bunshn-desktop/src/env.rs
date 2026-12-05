//! Environments: machines running a Bunshn server. "Local" is always there (it reads the local
//! `pairing.json`); remote ones are paired QUIC servers or SSH hosts, kept in `desktop.json`.
//! Each has its own connection; requests go to the environment that owns their project.

use async_channel::Sender;
use serde::{Deserialize, Serialize};

use crate::net::{Cmd, Reply, Status};

pub type EnvId = String;

pub const LOCAL: &str = "local";
pub const DEFAULT_SSH_COMMAND: &str = "bunshn-server --stdio";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Kind {
    Local,
    /// A paired server: address, pinned certificate (SHA-256 hex) and token.
    Quic {
        addr: String,
        cert_sha256: String,
        token: String,
    },
    /// `ssh <host> <command>`; SSH does encryption and auth.
    Ssh {
        host: String,
        command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvConfig {
    pub id: EnvId,
    pub name: String,
    #[serde(flatten)]
    pub kind: Kind,
}

impl EnvConfig {
    pub fn local() -> Self {
        Self {
            id: LOCAL.to_owned(),
            name: "Local".to_owned(),
            kind: Kind::Local,
        }
    }

    /// "QUIC · host:7878", "SSH · you@devbox", "This computer".
    pub fn describe(&self) -> String {
        match &self.kind {
            Kind::Local => "This computer".to_owned(),
            Kind::Quic { addr, .. } => format!("QUIC · {addr}"),
            Kind::Ssh { host, .. } => format!("SSH · {host}"),
        }
    }

    pub fn icon(&self) -> &'static str {
        match self.kind {
            Kind::Local => "laptop",
            Kind::Quic { .. } => "server",
            Kind::Ssh { .. } => "terminal",
        }
    }
}

/// A live environment: its config, connection state and command queue.
pub struct Env {
    pub cfg: EnvConfig,
    pub status: Status,
    pub version: Option<String>,
    pub cmds: Sender<Cmd>,
    /// Harnesses installed on that machine, once asked (`ListHarnesses` after connecting).
    pub harnesses: Option<Vec<bunshn_protocol::HarnessInfo>>,
    /// What each harness runs when no model or effort is picked (`HarnessDefault`), once asked;
    /// `None`s while the answer is pending or the harness could not say.
    pub defaults: Vec<(
        bunshn_protocol::Provider,
        Option<bunshn_protocol::ModelInfo>,
        Option<String>,
    )>,
}

impl Env {
    /// "Default (Opus 5.5 · Medium)", or plain "Default" while unknown.
    pub fn default_label(&self, p: bunshn_protocol::Provider) -> String {
        let (model, effort) = match self.defaults.iter().find(|(x, ..)| *x == p) {
            Some((_, m, _)) => (m.as_ref().map(|m| m.name.clone()), self.default_effort(p)),
            None => (None, None),
        };
        let parts: Vec<String> = model.into_iter().chain(effort).collect();
        match parts.is_empty() {
            true => "Default".to_owned(),
            false => format!("Default ({})", parts.join(" · ")),
        }
    }

    /// The harness's default effort as the picker names levels ("Extra high"), else its word.
    pub fn default_effort(&self, p: bunshn_protocol::Provider) -> Option<String> {
        let (_, _, e) = self.defaults.iter().find(|(x, ..)| *x == p)?;
        let w = e.as_deref()?;
        let mut c = w.chars();
        Some(match w {
            "xhigh" => "Extra high".to_owned(),
            _ => c.next()?.to_uppercase().chain(c).collect(),
        })
    }
}

impl Env {
    /// Whether `p` is installed there: `None` while unknown.
    pub fn has(&self, p: bunshn_protocol::Provider) -> Option<bool> {
        let list = self.harnesses.as_ref()?;
        Some(list.iter().any(|h| h.provider == p && h.version.is_some()))
    }
}

impl Env {
    pub fn connected(&self) -> bool {
        matches!(self.status, Status::Connected)
    }

    pub(crate) fn dispatch(
        &self,
        req: bunshn_protocol::Request,
    ) -> Option<async_channel::Receiver<Reply>> {
        let (reply, rx) = async_channel::bounded(1);
        self.cmds.try_send(Cmd { req, reply }).ok()?;
        Some(rx)
    }
}

/// A short environment name from what the user typed: the host part of `user@host:port`.
pub fn default_name(target: &str) -> String {
    let t = target.trim();
    let host = t.rsplit_once('@').map_or(t, |(_, h)| h);
    let host = match host.rsplit_once(':') {
        Some((h, p)) if p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    if host.parse::<std::net::IpAddr>().is_ok() {
        return host.to_owned();
    }
    host.split('.').next().unwrap_or(host).to_owned()
}

/// A fingerprint as `9f:3a:c1:…:e7:42` (first and last three bytes).
pub fn short_fingerprint(hex: &str) -> String {
    let pairs: Vec<&str> = hex
        .as_bytes()
        .chunks(2)
        .filter_map(|c| std::str::from_utf8(c).ok())
        .collect();
    if pairs.len() <= 6 {
        return pairs.join(":");
    }
    format!(
        "{}:…:{}",
        pairs[..3].join(":"),
        pairs[pairs.len() - 3..].join(":")
    )
}

/// A fingerprint as `SHA256:9f:3a:…` in full, as `bunshn-server pair` prints it.
pub fn full_fingerprint(hex: &str) -> String {
    let pairs: Vec<&str> = hex
        .as_bytes()
        .chunks(2)
        .filter_map(|c| std::str::from_utf8(c).ok())
        .collect();
    format!("SHA256:{}", pairs.join(":"))
}

/// A new environment id unlike the existing ones.
pub fn new_id(name: &str, taken: &[&str]) -> EnvId {
    let base: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let base = if base.is_empty() || base == LOCAL {
        "env".to_owned()
    } else {
        base
    };
    let mut id = base.clone();
    let mut n = 2;
    while taken.contains(&id.as_str()) {
        id = format!("{base}-{n}");
        n += 1;
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn names_ids_and_fingerprints() {
        assert_eq!(default_name("you@devbox.tail1234.ts.net"), "devbox");
        assert_eq!(default_name("devbox.lan:7878"), "devbox");
        assert_eq!(default_name("10.0.0.5:7878"), "10.0.0.5");
        assert_eq!(new_id("devbox", &["devbox"]), "devbox-2");
        assert_eq!(new_id("Local", &[]), "env");
        let fp = "9f3ac1".to_owned() + &"00".repeat(26) + "e7aa42";
        assert_eq!(short_fingerprint(&fp), "9f:3a:c1:…:e7:aa:42");
        assert!(full_fingerprint(&fp).starts_with("SHA256:9f:3a:c1:00"));
        let cfg = EnvConfig {
            id: "d".into(),
            name: "d".into(),
            kind: Kind::Ssh {
                host: "you@devbox".into(),
                command: DEFAULT_SSH_COMMAND.into(),
            },
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains(r#""kind":"ssh""#), "{json}");
        assert_eq!(serde_json::from_str::<EnvConfig>(&json).unwrap(), cfg);
    }
}
