//! Environments: machines running a Bunshn server. "This computer" is always there (it reads the local
//! `pairing.json`); remote ones are paired QUIC servers or SSH hosts, kept in `desktop.json`.
//! Each has its own connection; requests go to the environment that owns their project.

use async_channel::Sender;
use bunshn_client::choices::{default_label, effort_word};
use bunshn_protocol::Secret;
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
        token: Secret,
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

/// A computer paired before the own one was called "This computer" may have that name, and the
/// composer picks by name: it is shown under another one.
pub(crate) fn not_the_own_name(mut cfg: EnvConfig) -> EnvConfig {
    if cfg.name == EnvConfig::local().name {
        cfg.name.push_str(" 2");
    }
    cfg
}

impl EnvConfig {
    pub fn local() -> Self {
        Self {
            id: LOCAL.to_owned(),
            name: "This computer".to_owned(),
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

impl Kind {
    /// The state while there is no connection yet: the local server may have to start first.
    pub fn connecting(&self) -> &'static str {
        match self {
            Kind::Local => "Starting…",
            _ => "Connecting…",
        }
    }

    /// Both reach the same server: a list with it twice would show its projects twice.
    fn same_server(&self, other: &Self) -> bool {
        match (self, other) {
            (Kind::Quic { cert_sha256: a, .. }, Kind::Quic { cert_sha256: b, .. }) => {
                a.eq_ignore_ascii_case(b)
            }
            _ => self == other,
        }
    }
}

/// Keep a remote environment in `list`. A server that is there already gets the new address and
/// token, and keeps its id and, unless a new one is `typed`, its name.
pub fn put(list: &mut Vec<EnvConfig>, kind: Kind, typed: &str) -> EnvConfig {
    let typed = typed.trim();
    if let Some(i) = list.iter().position(|e| e.kind.same_server(&kind)) {
        list[i].kind = kind;
        if !typed.is_empty() {
            list[i].name = free_name(list, typed, Some(&list[i].id));
        }
        return list[i].clone();
    }
    let name = match &kind {
        _ if !typed.is_empty() => typed.to_owned(),
        Kind::Quic { addr, .. } => default_name(addr),
        Kind::Ssh { host, .. } => default_name(host),
        Kind::Local => LOCAL.to_owned(),
    };
    let taken: Vec<&str> = list.iter().map(|e| e.id.as_str()).collect();
    let cfg = EnvConfig {
        id: new_id(&name, &taken),
        name: free_name(list, &name, None),
        kind,
    };
    list.push(cfg.clone());
    cfg
}

/// `name`, with a number if another environment than `own` has it: the composer picks them by
/// name.
pub fn free_name(list: &[EnvConfig], name: &str, own: Option<&str>) -> String {
    let local = EnvConfig::local();
    let taken = |n: &str| {
        let others = list.iter().filter(|e| Some(e.id.as_str()) != own);
        others.chain([&local]).any(|e| e.name == n)
    };
    let numbered = (2..).map(|n| format!("{name} {n}"));
    std::iter::once(name.to_owned())
        .chain(numbered)
        .find(|n| !taken(n))
        .unwrap_or_default()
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
    /// What that server said new threads run on (`runs.rs`); says nothing with an older server.
    pub runs: bunshn_client::choices::ServerRuns,
    /// The models of each harness there (`HarnessModels`), once asked; `None` until answered.
    pub lists: Vec<(
        bunshn_protocol::Provider,
        Option<Vec<bunshn_protocol::HarnessModel>>,
    )>,
    /// The lists that did not come, and when: asked again when a picker is opened later.
    pub failed: Vec<(bunshn_protocol::Provider, std::time::Instant)>,
    /// The last reading of each harness's plan there.
    pub limits: Vec<bunshn_client::limits::Reading>,
    /// Its threads go on by themselves after a usage limit (`Request::SetAutoResume`).
    pub auto_resume: bool,
    /// Where a new goal stops there.
    pub goal_cap: bunshn_protocol::GoalCap,
    /// Claude Code suggests the next prompt there; `None` until asked.
    pub suggests: Option<bool>,
}

impl Env {
    /// "Default (Opus 5.5 · Medium)", or plain "Default" while unknown.
    pub fn default_label(&self, p: bunshn_protocol::Provider) -> String {
        let known = self.defaults.iter().find(|(x, ..)| *x == p);
        let (model, effort) = known.map_or((None, None), |(_, m, e)| (m.as_ref(), e.as_deref()));
        default_label(model, effort)
    }

    /// The harness's default effort as the picker names levels ("Extra high"), else its word.
    pub fn default_effort(&self, p: bunshn_protocol::Provider) -> Option<String> {
        let (_, _, e) = self.defaults.iter().find(|(x, ..)| *x == p)?;
        e.as_deref().map(effort_word)
    }

    /// Whether `p` is installed there: `None` while unknown.
    pub fn has(&self, p: bunshn_protocol::Provider) -> Option<bool> {
        let list = self.harnesses.as_ref()?;
        Some(list.iter().any(|h| h.provider == p && h.version.is_some()))
    }

    pub fn reading(&self, p: bunshn_protocol::Provider) -> Option<&bunshn_client::limits::Reading> {
        self.limits.iter().find(|r| r.limits.provider == p)
    }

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

    fn quic(addr: &str, cert: &str, token: &str) -> Kind {
        Kind::Quic {
            addr: addr.into(),
            cert_sha256: cert.into(),
            token: token.into(),
        }
    }

    #[core::prelude::v1::test]
    fn a_token_is_saved_as_it_was_and_not_printed() {
        let kind = quic("a:1", "ff", "s3cret");
        let was = r#"{"kind":"quic","addr":"a:1","cert_sha256":"ff","token":"s3cret"}"#;
        assert_eq!(serde_json::to_string(&kind).unwrap(), was);
        assert_eq!(serde_json::from_str::<Kind>(was).unwrap(), kind);
        assert!(!format!("{kind:?}").contains("s3cret"));
    }

    #[core::prelude::v1::test]
    fn several_servers_are_kept_and_a_known_one_is_paired_again() {
        let mut list = Vec::new();
        let a = put(&mut list, quic("10.0.0.5:7878", "aa", "t1"), "Tower");
        let b = put(&mut list, quic("devbox.lan:7878", "bb", "t2"), "");
        assert_eq!((&*a.name, &*b.name), ("Tower", "devbox"));

        // The same certificate at a new address: no second entry, and it is still "Tower".
        let again = put(&mut list, quic("100.64.0.1:7878", "AA", "t3"), "");
        assert_eq!((&again.id, &*again.name), (&a.id, "Tower"));
        assert_eq!(list, [again.clone(), b.clone()]);
        assert_eq!(again.kind, quic("100.64.0.1:7878", "AA", "t3"));
        assert_eq!(
            put(&mut list, again.kind.clone(), "Tower").name,
            "Tower",
            "its own name is free to it"
        );

        // Names stay apart, also from this computer's.
        let c = put(&mut list, quic("10.0.0.6:7878", "cc", "t4"), "Tower");
        assert_eq!(c.name, "Tower 2");
        assert_eq!(
            free_name(&list, "This computer", Some(&c.id)),
            "This computer 2"
        );
        let ids: std::collections::HashSet<_> = list.iter().map(|e| &e.id).collect();
        assert_eq!(ids.len(), 3);
    }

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
