//! Accounts on git hosts (GitHub, GitLab, Bitbucket and self-hosted ones): sign-in with a
//! code or a pasted token, the stored tokens, and the pull request calls of each host.
//!
//! Tokens live in `<data>/forges.json`, an owner-only file beside the server's other secrets,
//! encrypted (`vault.rs`).
//! They are sent to `curl` on stdin, so they never show in a process list, and never logged.

use std::{
    collections::BTreeMap,
    path::Path,
    process::Command,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use anyhow::{Context as _, Result, anyhow, bail};
use bunshn_protocol::{DeviceCode, Forge, ForgeKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    checkpoint::{run_tail, run_with},
    git, vault,
};

const FILE: &str = "forges.json";

/// The app Bunshn signs in as on github.com and gitlab.com. Public by design: the code flow
/// needs no secret. Empty until an app is registered; `BUNSHN_GITHUB_CLIENT_ID` and
/// `BUNSHN_GITLAB_CLIENT_ID` override them.
const GITHUB_CLIENT_ID: &str = "";
const GITLAB_CLIENT_ID: &str = "";

/// A host the server can sign in to with a code, and the app it signs in as.
#[derive(Debug, Clone)]
pub struct Client {
    pub host: String,
    pub kind: ForgeKind,
    pub id: String,
}

/// The built-in sign-in apps that have an id.
pub fn default_clients() -> Vec<Client> {
    [
        (
            "github.com",
            ForgeKind::GitHub,
            "BUNSHN_GITHUB_CLIENT_ID",
            GITHUB_CLIENT_ID,
        ),
        (
            "gitlab.com",
            ForgeKind::GitLab,
            "BUNSHN_GITLAB_CLIENT_ID",
            GITLAB_CLIENT_ID,
        ),
    ]
    .into_iter()
    .filter_map(|(host, kind, var, built_in)| {
        let id = std::env::var(var).unwrap_or_else(|_| built_in.to_owned());
        (!id.is_empty()).then(|| Client {
            host: host.to_owned(),
            kind,
            id,
        })
    })
    .collect()
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    pub kind: ForgeKind,
    pub token: String,
    /// The name shown in settings.
    #[serde(default)]
    pub user: Option<String>,
    /// Send `basic:token` as HTTP Basic instead of a Bearer token (Bitbucket Cloud API tokens).
    #[serde(default)]
    pub basic: Option<String>,
    /// Code sign-in on GitLab: the token expires and is renewed with this.
    #[serde(default)]
    pub refresh: Option<String>,
    /// Unix seconds.
    #[serde(default)]
    pub expires_at: Option<i64>,
}

/// The accounts file.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    accounts: BTreeMap<String, Account>,
    /// What each self-hosted host turned out to run, so it is asked only once.
    #[serde(default)]
    kinds: BTreeMap<String, ForgeKind>,
}

impl Stored {
    /// What is encrypted in the file.
    fn secrets(&mut self) -> impl Iterator<Item = &mut String> {
        let accounts = self.accounts.values_mut();
        accounts.flat_map(|a| a.refresh.iter_mut().chain([&mut a.token]))
    }
}

fn read(data: &Path) -> Result<Stored> {
    let mut stored = read_sealed(data)?;
    stored.secrets().for_each(vault::open);
    Ok(stored)
}

fn read_sealed(data: &Path) -> Result<Stored> {
    match std::fs::read(data.join(FILE)) {
        Ok(b) => Ok(serde_json::from_slice(&b).unwrap_or_default()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Stored::default()),
        Err(e) => Err(e).context(FILE),
    }
}

/// Change the accounts file: one change at a time, each to what the file holds now, and none
/// when it is there but cannot be read.
fn edit(data: &Path, change: impl FnOnce(&mut Stored)) -> Result<()> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(PoisonError::into_inner);
    let mut stored = read(data)?;
    change(&mut stored);
    stored.secrets().try_for_each(vault::seal)?;
    let tmp = data.join(format!("{FILE}.tmp"));
    crate::identity::write_private(&tmp, &serde_json::to_vec_pretty(&stored)?)?;
    std::fs::rename(&tmp, data.join(FILE)).context(FILE)
}

/// Encrypt what an older version, or one without a keychain, left plain.
pub fn protect(data: &Path) {
    let mut stored = read_sealed(data).unwrap_or_default();
    if stored.secrets().any(|s| !vault::is_sealed(s))
        && vault::on()
        && let Err(e) = edit(data, |_| {})
    {
        eprintln!("{FILE}: {e:#}");
    }
}

/// The accounts that can be used: not one whose token cannot be decrypted now.
pub fn load(data: &Path) -> BTreeMap<String, Account> {
    let mut accounts = read(data).unwrap_or_default().accounts;
    accounts.retain(|_, a| !vault::is_sealed(&a.token));
    accounts
}

/// What `host` runs: known from its account, its name or its sign-in app, else asked of the
/// host itself. Each product answers its own API path with JSON, signed in or not.
pub fn kind_of(data: &Path, host: &str, clients: &[Client]) -> Option<ForgeKind> {
    let stored = read(data).unwrap_or_default();
    if let Some(kind) = stored
        .accounts
        .get(host)
        .map(|a| a.kind)
        .or_else(|| default_kind(host))
        .or_else(|| clients.iter().find(|c| c.host == host).map(|c| c.kind))
        .or_else(|| stored.kinds.get(host).copied())
    {
        return Some(kind);
    }
    let base = origin(host);
    let answers = |path: &str, codes: &[u16]| {
        http(data, &format!("{base}{path}"), None, Body::Get)
            .is_some_and(|(code, v)| codes.contains(&code) && v.is_object())
    };
    // shortcut: a host that answers none of these is asked again on every listing, add a
    // "not recognised" cache if that proves slow.
    let kind = if answers("/rest/api/1.0/application-properties", &[200]) {
        ForgeKind::BitbucketServer
    } else if answers("/api/v3/meta", &[200, 401]) {
        ForgeKind::GitHub
    } else if answers("/api/v4/version", &[200, 401]) {
        ForgeKind::GitLab
    } else {
        return None;
    };
    let remember = |f: &mut Stored| {
        f.kinds.insert(host.to_owned(), kind);
    };
    if let Err(e) = edit(data, remember) {
        eprintln!("forge: could not remember what {host} runs: {e:#}");
    }
    Some(kind)
}

pub fn sign_out(data: &Path, host: &str) -> Result<()> {
    edit(data, |f| {
        f.accounts.remove(host);
    })
}

/// Hosts for settings: those of the projects' remotes, then every other host with an account.
pub fn list(data: &Path, clients: &[Client], remote_hosts: &[String]) -> Vec<Forge> {
    let accounts = load(data);
    let mut hosts: Vec<&String> = remote_hosts.iter().chain(accounts.keys()).collect();
    let mut seen = std::collections::HashSet::new();
    hosts.retain(|h| seen.insert(*h));
    hosts
        .into_iter()
        .map(|host| Forge {
            kind: kind_of(data, host, clients),
            // Signed in even when the host would not tell us a name.
            user: accounts
                .get(host)
                .map(|a| a.user.clone().unwrap_or_default()),
            code_sign_in: clients.iter().any(|c| &c.host == host),
            host: host.clone(),
        })
        .collect()
}

/// A repository on a host, from a git remote URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    /// As in [`Forge::host`]: `host[:port]`, or `http://host[:port]` for a plain-HTTP host.
    pub host: String,
    /// `owner/repo` (GitLab: any depth), without `.git`.
    pub path: String,
}

pub fn parse_remote(url: &str) -> Option<Remote> {
    let url = url.trim();
    let (host, path) = match url.split_once("://") {
        Some((scheme, rest)) => {
            let (authority, path) = rest.split_once('/')?;
            let authority = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            let host = match scheme {
                "https" => authority.to_owned(),
                "http" => format!("http://{authority}"),
                // The SSH port is not the web port.
                _ => authority.split(':').next()?.to_owned(),
            };
            (host, path)
        }
        // git@host:owner/repo
        None => {
            let (authority, path) = url.split_once(':')?;
            let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
            (host.to_owned(), path)
        }
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    if host.is_empty() || !path.contains('/') {
        return None;
    }
    Some(Remote {
        host: host.to_ascii_lowercase(),
        path: path.to_owned(),
    })
}

/// A host as the user typed it, in the form accounts are keyed by. Plain HTTP only for this
/// machine: a token must not cross a network unencrypted.
pub fn clean_host(input: &str) -> Result<String> {
    let s = input.trim().trim_end_matches('/').to_ascii_lowercase();
    let (http, rest) = match s.split_once("://") {
        Some(("https", r)) => (false, r),
        Some(("http", r)) => (true, r),
        Some(_) => bail!("the host must be a web address"),
        None => (false, s.as_str()),
    };
    let name = rest.split(':').next().unwrap_or_default();
    let ok = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':');
    if name.is_empty() || !rest.chars().all(ok) {
        bail!("{input} is not a host name");
    }
    if http && !matches!(name, "127.0.0.1" | "localhost") {
        bail!("only https hosts can be used");
    }
    Ok(if http {
        format!("http://{rest}")
    } else {
        rest.to_owned()
    })
}

pub fn default_kind(host: &str) -> Option<ForgeKind> {
    match host {
        "github.com" => Some(ForgeKind::GitHub),
        "gitlab.com" => Some(ForgeKind::GitLab),
        "bitbucket.org" => Some(ForgeKind::Bitbucket),
        _ => None,
    }
}

fn origin(host: &str) -> String {
    if host.contains("://") {
        host.to_owned()
    } else {
        format!("https://{host}")
    }
}

/// The REST base of `host`.
pub fn api(kind: ForgeKind, host: &str) -> String {
    match (kind, host) {
        (ForgeKind::GitHub, "github.com") => "https://api.github.com".to_owned(),
        (ForgeKind::GitHub, _) => format!("{}/api/v3", origin(host)),
        (ForgeKind::GitLab, _) => format!("{}/api/v4", origin(host)),
        (ForgeKind::Bitbucket, "bitbucket.org") => "https://api.bitbucket.org/2.0".to_owned(),
        (ForgeKind::Bitbucket, _) => format!("{}/2.0", origin(host)),
        (ForgeKind::BitbucketServer, _) => format!("{}/rest/api/1.0", origin(host)),
    }
}

// ---- http through curl ----

pub(crate) enum Body<'a> {
    Get,
    Json(Value),
    Put(Value),
    Form(&'a [(&'a str, &'a str)]),
}

pub(crate) fn quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The curl config of a request; it goes to curl's stdin.
fn curl_config(url: &str, auth: Option<&Account>, body: &Body) -> String {
    let mut lines = vec![
        "silent".to_owned(),
        "show-error".to_owned(),
        "connect-timeout = 5".to_owned(),
        "max-time = 30".to_owned(),
        format!("url = {}", quote(url)),
        "header = \"Accept: application/json\"".to_owned(),
        "header = \"User-Agent: bunshn\"".to_owned(),
        "write-out = \"\\n%{http_code}\"".to_owned(),
    ];
    match auth {
        Some(Account {
            basic: Some(user),
            token,
            ..
        }) => lines.push(format!("user = {}", quote(&format!("{user}:{token}")))),
        Some(a) => lines.push(format!(
            "header = {}",
            quote(&format!("Authorization: Bearer {}", a.token))
        )),
        None => {}
    }
    match body {
        Body::Get => {}
        Body::Json(v) | Body::Put(v) => {
            let put = matches!(body, Body::Put(_));
            let method = if put { "PUT" } else { "POST" };
            lines.push(format!("request = \"{method}\""));
            lines.push("header = \"Content-Type: application/json\"".to_owned());
            lines.push(format!("data = {}", quote(&v.to_string())));
        }
        Body::Form(pairs) => {
            for (k, v) in *pairs {
                lines.push(format!("data-urlencode = {}", quote(&format!("{k}={v}"))));
            }
        }
    }
    lines.join("\n") + "\n"
}

/// Send a request: the HTTP status and the JSON body (`Null` when it is not JSON). `None` when
/// curl is missing or the host cannot be reached.
pub(crate) fn http(
    cwd: &Path,
    url: &str,
    auth: Option<&Account>,
    body: Body,
) -> Option<(u16, Value)> {
    let mut cmd = Command::new("curl");
    cmd.args(["-K", "-"]).current_dir(cwd);
    let out = run_with(
        cmd,
        Some(curl_config(url, auth, &body).as_bytes()),
        Duration::from_secs(45),
    )
    .ok()
    .filter(|o| o.ok)?;
    let text = String::from_utf8_lossy(&out.stdout);
    let (body, code) = text.trim_end().rsplit_once('\n')?;
    Some((
        code.trim().parse().ok()?,
        serde_json::from_str(body).unwrap_or_default(),
    ))
}

/// The last `max` bytes of a text on a host, such as a log: the HTTP status and the bytes. Hosts
/// send on to their storage for these. The sign-in is for the host alone, so it is left out then.
pub(crate) fn fetch_end(
    cwd: &Path,
    url: &str,
    auth: &Account,
    max: usize,
) -> Option<(u16, Vec<u8>)> {
    let (mut url, mut auth) = (url.to_owned(), Some(auth));
    for _ in 0..4 {
        let cfg = curl_config(&url, auth, &Body::Get)
            .replace("Accept: application/json", "Accept: */*")
            .replace("\\n%{http_code}", "\\n%{redirect_url}\\n%{http_code}");
        let mut cmd = Command::new("curl");
        cmd.args(["-K", "-"]).current_dir(cwd);
        // The address of a storage is long.
        let limit = Duration::from_secs(45);
        let out = run_tail(cmd, Some(cfg.as_bytes()), limit, max + 8192).ok()?;
        if !out.ok {
            return None;
        }
        let mut parts = out.stdout.rsplitn(3, |b| *b == b'\n');
        let code = std::str::from_utf8(parts.next()?)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let next = String::from_utf8_lossy(parts.next()?).trim().to_owned();
        let body = parts.next()?;
        if !(300..400).contains(&code) {
            return Some((code, body[body.len().saturating_sub(max)..].to_vec()));
        }
        // Never from https down to http.
        let scheme = |u: &str| u.split("://").next().unwrap_or_default().to_owned();
        if scheme(&next) != "https" && scheme(&next) != scheme(&url) {
            return None;
        }
        (url, auth) = (next, None);
    }
    None
}

/// Characters of what a host says that are shown.
const MESSAGE: usize = 300;

/// What a host wrote, as one line that is not long and hides nothing.
pub(crate) fn one_line(text: &str) -> String {
    let mut out = String::new();
    let mut left = MESSAGE;
    for c in text.split_whitespace().flat_map(|w| w.chars().chain([' '])) {
        if bunshn_client::words::hides(c) {
            continue;
        }
        if left == 0 {
            out.push('\u{2026}');
            break;
        }
        left -= 1;
        out.push(c);
    }
    out.trim_end().to_owned()
}

/// What a host said went wrong, as one line.
pub(crate) fn message(code: u16, v: &Value) -> String {
    let text = [
        &v["message"],
        &v["error_description"],
        &v["error"]["message"],
        &v["errors"][0]["message"],
        &v["error"],
    ]
    .into_iter()
    .find_map(|m| match m {
        Value::String(s) => Some(s.clone()),
        Value::Array(a) => Some(
            a.iter()
                .map(|x| x.as_str().map_or_else(|| x.to_string(), str::to_owned))
                .collect::<Vec<_>>()
                .join("; "),
        ),
        _ => None,
    })
    .unwrap_or_else(|| "request failed".to_owned());
    format!("the host answered {code}: {}", one_line(&text))
}

// ---- accounts ----

/// Who a token belongs to; an error when the host refuses it.
fn whoami(data: &Path, host: &str, acct: &Account) -> Result<Option<String>> {
    let base = api(acct.kind, host);
    let (path, field) = match acct.kind {
        ForgeKind::GitHub => ("/user", "login"),
        ForgeKind::GitLab => ("/user", "username"),
        ForgeKind::Bitbucket => ("/user", "username"),
        // Data Center has no "who am I"; any authorised read proves the token.
        ForgeKind::BitbucketServer => ("/projects?limit=1", ""),
    };
    let (code, v) = http(data, &format!("{base}{path}"), Some(acct), Body::Get)
        .ok_or_else(|| anyhow!("could not reach {host}"))?;
    match code {
        200 => Ok(v[field]
            .as_str()
            .or(v["display_name"].as_str())
            .map(str::to_owned)
            .or_else(|| acct.basic.clone())),
        401 | 403 => bail!("{host} refused the token"),
        _ => bail!("{}", message(code, &v)),
    }
}

/// Check a pasted token with the host, then store it.
pub fn set_token(
    data: &Path,
    host: &str,
    user: Option<String>,
    token: &str,
    clients: &[Client],
) -> Result<()> {
    let host = clean_host(host)?;
    let Some(kind) = kind_of(data, &host, clients) else {
        bail!("Bunshn does not recognise {host}: it works with GitHub, GitLab and Bitbucket");
    };
    let token = token.trim();
    if token.is_empty() {
        bail!("the token is empty");
    }
    let user = user.map(|u| u.trim().to_owned()).filter(|u| !u.is_empty());
    let mut acct = Account {
        kind,
        token: token.to_owned(),
        // Only Bitbucket Cloud's API tokens are sent with a name.
        basic: user.clone().filter(|_| kind == ForgeKind::Bitbucket),
        user: None,
        refresh: None,
        expires_at: None,
    };
    acct.user = whoami(data, &host, &acct)?.or(user);
    edit(data, |f| {
        f.accounts.insert(host, acct);
    })
}

fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The account for `host`, with an expired token renewed first.
pub fn account(data: &Path, host: &str, clients: &[Client]) -> Option<Account> {
    let acct = load(data).remove(host)?;
    let stale = acct.expires_at.is_some_and(|t| t - 60 < now());
    let (true, Some(refresh), Some(client)) = (
        stale,
        acct.refresh.as_deref(),
        clients.iter().find(|c| c.host == host),
    ) else {
        return Some(acct);
    };
    let form = [
        ("client_id", client.id.as_str()),
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh),
    ];
    let (code, v) = http(data, &token_url(client), None, Body::Form(&form))?;
    if code != 200 {
        // Another request may have renewed it first.
        return load(data).remove(host);
    }
    let fresh = with_token(acct.clone(), &v)?;
    let renew = |f: &mut Stored| {
        // Signed out, or in again, meanwhile: that stands.
        if let Some(a) = f.accounts.get_mut(host).filter(|a| a.token == acct.token) {
            a.clone_from(&fresh);
        }
    };
    if let Err(e) = edit(data, renew) {
        eprintln!("forge: could not store the renewed token: {e:#}");
    }
    Some(fresh)
}

/// `acct` with the tokens of a token-endpoint answer.
fn with_token(mut acct: Account, v: &Value) -> Option<Account> {
    acct.token = v["access_token"].as_str()?.to_owned();
    acct.refresh = v["refresh_token"].as_str().map(str::to_owned);
    acct.expires_at = v["expires_in"].as_i64().map(|s| now() + s);
    Some(acct)
}

// ---- sign-in with a code (RFC 8628) ----

fn device_url(c: &Client) -> String {
    match c.kind {
        ForgeKind::GitLab => format!("{}/oauth/authorize_device", origin(&c.host)),
        _ => format!("{}/login/device/code", origin(&c.host)),
    }
}

fn token_url(c: &Client) -> String {
    match c.kind {
        ForgeKind::GitLab => format!("{}/oauth/token", origin(&c.host)),
        _ => format!("{}/login/oauth/access_token", origin(&c.host)),
    }
}

/// Ask the host for a code: what to show the user, and the secret half to poll with.
pub fn device_start(data: &Path, c: &Client) -> Result<(DeviceCode, String)> {
    // The least each host offers that can open a pull request.
    let scope = match c.kind {
        ForgeKind::GitLab => "api",
        _ => "repo",
    };
    let form = [("client_id", c.id.as_str()), ("scope", scope)];
    let (code, v) = http(data, &device_url(c), None, Body::Form(&form))
        .ok_or_else(|| anyhow!("could not reach {}", c.host))?;
    let field = |k: &str| v[k].as_str().map(str::to_owned);
    let (Some(device), Some(user_code), Some(uri)) = (
        field("device_code"),
        field("user_code"),
        field("verification_uri"),
    ) else {
        bail!("{}", message(code, &v));
    };
    Ok((
        DeviceCode {
            user_code,
            verification_uri: uri,
            interval: v["interval"].as_u64().unwrap_or(5) as u32,
            expires_in: v["expires_in"].as_u64().unwrap_or(900) as u32,
        },
        device,
    ))
}

pub enum Poll {
    Waiting,
    Done,
    Failed(String),
}

/// Ask once whether the user has entered the code; on success the account is stored.
pub fn device_poll(data: &Path, c: &Client, device_code: &str) -> Poll {
    let form = [
        ("client_id", c.id.as_str()),
        ("device_code", device_code),
        ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
    ];
    let Some((code, v)) = http(data, &token_url(c), None, Body::Form(&form)) else {
        // The network dropped for a moment: the next poll tries again.
        return Poll::Waiting;
    };
    let blank = Account {
        kind: c.kind,
        token: String::new(),
        user: None,
        basic: None,
        refresh: None,
        expires_at: None,
    };
    let Some(mut acct) = with_token(blank, &v) else {
        return match v["error"].as_str() {
            Some("authorization_pending" | "slow_down") => Poll::Waiting,
            Some("expired_token") => Poll::Failed("the code expired; sign in again".to_owned()),
            Some("access_denied") => Poll::Failed("sign-in was cancelled".to_owned()),
            _ => Poll::Failed(message(code, &v)),
        };
    };
    acct.user = whoami(data, &c.host, &acct).ok().flatten();
    let store = |f: &mut Stored| {
        f.accounts.insert(c.host.clone(), acct);
    };
    match edit(data, store) {
        Ok(()) => Poll::Done,
        Err(e) => Poll::Failed(format!("could not store the token: {e:#}")),
    }
}

// ---- pull requests on hosts other than GitHub ----

pub(crate) fn pr_path(kind: ForgeKind, remote: &Remote) -> Option<String> {
    Some(match kind {
        ForgeKind::GitLab => format!("/projects/{}/merge_requests", git::pct_encode(&remote.path)),
        ForgeKind::Bitbucket => format!("/repositories/{}/pullrequests", remote.path),
        ForgeKind::BitbucketServer => {
            // HTTPS clone URLs carry a leading `scm/`.
            let path = remote.path.strip_prefix("scm/").unwrap_or(&remote.path);
            let (project, repo) = path.split_once('/')?;
            format!("/projects/{project}/repos/{repo}/pull-requests")
        }
        ForgeKind::GitHub => return None,
    })
}

/// Open a pull request (GitLab: merge request). GitHub goes through `git.rs`.
#[allow(clippy::too_many_arguments)]
pub fn create_pr(
    data: &Path,
    remote: &Remote,
    acct: &Account,
    title: &str,
    body: &str,
    head: &str,
    base: &str,
    draft: bool,
) -> git::ApiOutcome {
    use git::ApiOutcome::{Created, Failed, Unauthorized};
    let Some(path) = pr_path(acct.kind, remote) else {
        return Failed("cannot read the repository from the remote's address".to_owned());
    };
    let payload = match acct.kind {
        ForgeKind::GitLab => json!({
            "title": if draft { format!("Draft: {title}") } else { title.to_owned() },
            "description": body,
            "source_branch": head,
            "target_branch": base,
        }),
        ForgeKind::Bitbucket => json!({
            "title": title,
            "description": body,
            "source": {"branch": {"name": head}},
            "destination": {"branch": {"name": base}},
            "draft": draft,
        }),
        // Drafts need Data Center 8.18; older versions refuse the field, so it is left out.
        _ => json!({
            "title": title,
            "description": body,
            "fromRef": {"id": format!("refs/heads/{head}")},
            "toRef": {"id": format!("refs/heads/{base}")},
        }),
    };
    let url = format!("{}{path}", api(acct.kind, &remote.host));
    let Some((code, v)) = http(data, &url, Some(acct), Body::Json(payload)) else {
        return Failed(format!("could not reach {}", remote.host));
    };
    match code {
        200 | 201 => {
            let (link, number) = match acct.kind {
                ForgeKind::GitLab => (&v["web_url"], &v["iid"]),
                ForgeKind::Bitbucket => (&v["links"]["html"]["href"], &v["id"]),
                _ => (&v["links"]["self"][0]["href"], &v["id"]),
            };
            match link.as_str() {
                Some(url) => Created {
                    url: url.to_owned(),
                    number: number.as_u64(),
                },
                None => Failed("the host's answer had no link to the pull request".to_owned()),
            }
        }
        401 | 403 => Unauthorized,
        _ => Failed(message(code, &v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn remote(host: &str, path: &str) -> Option<Remote> {
        Some(Remote {
            host: host.into(),
            path: path.into(),
        })
    }

    #[test]
    fn what_a_host_says_is_short_and_hides_nothing() {
        let said = |s: &str| message(422, &serde_json::json!({ "message": s }));
        assert_eq!(said("No\n\u{202e}way "), "the host answered 422: No way");
        let long = said(&"word ".repeat(10_000));
        assert!(long.ends_with('\u{2026}') && long.chars().count() < 340);
    }

    #[test]
    fn remotes_give_host_and_path() {
        for (url, want) in [
            (
                "https://github.com/acme/widgets.git",
                remote("github.com", "acme/widgets"),
            ),
            (
                "git@github.com:acme/widgets.git",
                remote("github.com", "acme/widgets"),
            ),
            (
                "https://user@GitLab.com/a/b/c/",
                remote("gitlab.com", "a/b/c"),
            ),
            (
                "ssh://git@git.corp:7999/PROJ/repo.git",
                remote("git.corp", "PROJ/repo"),
            ),
            (
                "https://git.corp:8443/scm/PROJ/repo.git",
                remote("git.corp:8443", "scm/PROJ/repo"),
            ),
            (
                "http://127.0.0.1:9/o/r",
                remote("http://127.0.0.1:9", "o/r"),
            ),
            ("/srv/git/repo.git", None),
            ("https://github.com/only", None),
        ] {
            assert_eq!(parse_remote(url), want, "{url}");
        }
    }

    #[test]
    fn hosts_are_cleaned_and_plain_http_stays_local() {
        assert_eq!(clean_host(" https://Git.Corp/ ").unwrap(), "git.corp");
        assert_eq!(clean_host("git.corp:8443").unwrap(), "git.corp:8443");
        assert_eq!(
            clean_host("http://127.0.0.1:9").unwrap(),
            "http://127.0.0.1:9"
        );
        for bad in [
            "",
            "http://git.corp",
            "ftp://x",
            "a b",
            "git.corp/path",
            "x\"y",
        ] {
            assert!(clean_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_token_goes_in_a_header_or_as_basic_auth_never_in_the_url() {
        let mut acct = Account {
            kind: ForgeKind::Bitbucket,
            token: "s3cret\"x".into(),
            user: None,
            basic: None,
            refresh: None,
            expires_at: None,
        };
        let cfg = curl_config("https://h/x", Some(&acct), &Body::Get);
        assert!(
            cfg.contains("header = \"Authorization: Bearer s3cret\\\"x\""),
            "{cfg}"
        );
        assert!(cfg.contains("url = \"https://h/x\""));
        acct.basic = Some("me@example.com".into());
        let cfg = curl_config("https://h/x", Some(&acct), &Body::Get);
        assert!(
            cfg.contains("user = \"me@example.com:s3cret\\\"x\""),
            "{cfg}"
        );
        assert!(!cfg.contains("Bearer"));
    }

    /// Each change is made to what the file holds now, and none when it cannot be read.
    #[test]
    fn sign_ins_are_not_lost() {
        let data = crate::temp::temp_dir("forge");
        let add = |host: String| {
            let acct = Account {
                kind: ForgeKind::GitHub,
                token: "t".into(),
                user: None,
                basic: None,
                refresh: None,
                expires_at: None,
            };
            edit(&data, |f| {
                f.accounts.insert(host, acct);
            })
        };
        std::thread::scope(|s| {
            for i in 0..16 {
                s.spawn(move || add(format!("host{i}")).unwrap());
            }
        });
        assert_eq!(load(&data).len(), 16);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // The holder lets others write and replace the file, but not read it.
            let mut opts = std::fs::OpenOptions::new();
            let held = opts.read(true).share_mode(6).open(data.join(FILE));
            assert!(add("one more".into()).is_err());
            drop(held.unwrap());
            assert_eq!(load(&data).len(), 16);
        }
    }

    #[test]
    fn tokens_are_encrypted() {
        vault::test_key();
        let data = crate::temp::temp_dir("forge-vault");
        let old = json!({"accounts": {
            "a": {"kind": "GitLab", "token": "tok-a", "refresh": "tok-r"},
            "b": {"kind": "GitHub", "token": vault::sealed_elsewhere("tok-b")},
        }});
        std::fs::write(data.join(FILE), old.to_string()).unwrap();
        protect(&data);
        let text = std::fs::read_to_string(data.join(FILE)).unwrap();
        assert!(!text.contains("tok-"), "{text}");
        let all = load(&data);
        assert_eq!(all.keys().collect::<Vec<_>>(), ["a"]);
        assert_eq!(
            (&*all["a"].token, all["a"].refresh.as_deref()),
            ("tok-a", Some("tok-r"))
        );
        assert!(
            read(&data).unwrap().accounts.contains_key("b"),
            "kept for when its key is back"
        );
    }

    #[test]
    fn each_host_has_its_own_pull_request_path() {
        let r = |p: &str| remote("h", p).unwrap();
        assert_eq!(
            pr_path(ForgeKind::GitLab, &r("grp/sub/repo")).unwrap(),
            "/projects/grp%2Fsub%2Frepo/merge_requests"
        );
        assert_eq!(
            pr_path(ForgeKind::Bitbucket, &r("ws/repo")).unwrap(),
            "/repositories/ws/repo/pullrequests"
        );
        assert_eq!(
            pr_path(ForgeKind::BitbucketServer, &r("scm/PROJ/repo")).unwrap(),
            "/projects/PROJ/repos/repo/pull-requests"
        );
        assert_eq!(
            api(ForgeKind::GitHub, "ghe.corp"),
            "https://ghe.corp/api/v3"
        );
        assert_eq!(
            api(ForgeKind::Bitbucket, "bitbucket.org"),
            "https://api.bitbucket.org/2.0"
        );
    }
}
