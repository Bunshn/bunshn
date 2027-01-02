//! How much of its plan a harness's account has used (`Request::PlanLimits`), as the harness
//! itself says: Claude's `get_usage` control request, Codex `account/rateLimits/read`, OpenCode's
//! `/api/experimental/usage/limits`, Grok's `x.ai/billing`, Antigravity's `agy -p /usage`. None of
//! them runs a model. A harness that runs already is asked; else one is started for the question
//! and stopped again. The credentials stay with the harness.

use crate::limited::Lines;
use std::{
    ffi::OsString,
    path::Path,
    process::Stdio,
    time::{Duration, Instant},
};

use bunshn_protocol::{AccountLimits, EphemeralEvent, LimitState, LimitWindow, Provider};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncWriteExt, BufReader};

use crate::{
    Core,
    acp::{AcpProcess, Incoming},
    lock,
    store::{SAME_RESET, now_ms},
};

/// A harness is not asked again before this.
const FRESH: i64 = 5 * 60_000;
/// Nor, when it said that there is no limit, before this: that hardly changes.
const FRESH_NONE: i64 = 30 * 60_000;
const TIMEOUT: Duration = Duration::from_secs(30);
/// Bounds what a harness can make us keep and send.
const MAX_WINDOWS: usize = 24;

/// The plan's name, what is used of it and `AccountLimits::account`.
type Reading = (Option<String>, LimitState, Option<String>);

/// `AccountLimits::account` for what the harness calls the account. That itself, often an email,
/// never leaves the server.
fn hashed(p: Provider, id: &[&str]) -> Option<String> {
    if id.iter().all(|s| s.is_empty()) {
        return None;
    }
    let of = format!(
        "bunshn account\n{}\n{}",
        crate::defaults::key(p),
        id.join("\n")
    );
    let hash = Sha256::digest(of);
    Some(hash[..16].iter().map(|b| format!("{b:02x}")).collect())
}

/// The last reading of each harness. The lock is held while one is asked, so that several
/// clients cause one reading.
#[derive(Default)]
pub struct Plans([tokio::sync::Mutex<Option<AccountLimits>>; 5]);

impl Plans {
    fn of(&self, p: Provider) -> &tokio::sync::Mutex<Option<AccountLimits>> {
        &self.0[match p {
            Provider::ClaudeCode => 0,
            Provider::OpenCode => 1,
            Provider::Codex => 2,
            Provider::Grok => 3,
            Provider::Antigravity => 4,
        }]
    }
}

/// Why nothing is known. Every client sees it, so only words of our own: what a harness says of an
/// error can name an account or a path.
fn unknown(why: &'static str) -> Reading {
    (None, LimitState::Unknown(why.to_owned()), None)
}

/// A failed reading, in words that every client may see.
#[derive(Debug)]
pub struct Failed(&'static str);

impl std::fmt::Display for Failed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Failed {}

pub const NO_ANSWER: Failed = Failed("It gave no answer.");
const REFUSED: Failed = Failed("It refused to say.");
const NOT_STARTED: Failed = Failed("It could not be started.");

/// `e` for the clients; what else it says is dropped.
fn failed(e: &anyhow::Error) -> Reading {
    let said = e.downcast_ref::<Failed>();
    unknown(said.unwrap_or(&NO_ANSWER).0)
}

/// Whether `r` can answer without asking the harness. `again`: the user wants a new one, unless
/// this one is no older than that.
fn fresh(r: &AccountLimits, again: Option<Duration>, now: i64) -> bool {
    let age = now - r.read_at;
    if let Some(again) = again {
        return (0..again.as_millis() as i64).contains(&age);
    }
    let (keep, reset) = match &r.state {
        LimitState::None => (FRESH_NONE, false),
        LimitState::Known(w) => (
            FRESH,
            w.iter()
                .filter_map(|w| w.resets_at)
                .any(|at| r.read_at < at && at <= now),
        ),
        LimitState::Unknown(_) => (FRESH, false),
    };
    (0..keep).contains(&age) && !reset
}

/// Whether `windows` can be of the account that `last` was read from: a limit that was not reset
/// since still has its reset at the same time. Once all were, nothing says whose they are.
fn same_account(last: &AccountLimits, windows: &[LimitWindow], now: i64) -> bool {
    let LimitState::Known(before) = &last.state else {
        return false;
    };
    let open = |w: &&LimitWindow| w.resets_at.is_some_and(|at| at > now);
    let mut open = before.iter().filter(open).peekable();
    open.peek().is_some()
        && open.all(|b| {
            let same = |w: &&LimitWindow| w.short == b.short;
            let resets = windows.iter().find(same).and_then(|w| w.resets_at);
            resets.is_some_and(|at| (at - b.resets_at.unwrap_or(0)).abs() < SAME_RESET)
        })
}

impl Core {
    /// `name`: worth a new process if it is not known yet whose limits these are.
    pub async fn plan_limits(
        &self,
        p: Provider,
        again: bool,
        start: bool,
        name: bool,
    ) -> AccountLimits {
        let again = again.then_some(self.timeouts.limits_again);
        let mut slot = self.plans.of(p).lock().await;
        if let Some(r) = slot.as_ref().filter(|r| fresh(r, again, now_ms())) {
            return AccountLimits {
                now: now_ms(),
                ..r.clone()
            };
        }
        // A Claude at work does not say whose it is, one that starts does.
        let nameless = slot.as_ref().is_none_or(|r| r.account.is_none());
        let new = match name && start && nameless && p == Provider::ClaudeCode {
            true => Some(self.ask_new(p).await),
            false => None,
        };
        let asked = match new {
            Some(Ok(r)) if matches!(r.1, LimitState::Known(_)) => Some(Ok(r)),
            new => match (self.ask_running(p).await, new) {
                (Some(r), _) => Some(r),
                (None, Some(r)) => Some(r),
                (None, None) if start => Some(self.ask_new(p).await),
                (None, None) => None,
            },
        };
        let now = now_ms();
        let Some(reading) = asked else {
            let last = slot.clone().unwrap_or(AccountLimits {
                provider: p,
                plan: None,
                state: LimitState::Unknown(String::new()),
                read_at: 0,
                now,
                account: None,
            });
            return AccountLimits { now, ..last };
        };
        // A failed reading takes the place of the last one: an old number is never shown.
        let (plan, mut state, mut account) = reading.unwrap_or_else(|e| failed(&e));
        if let LimitState::Known(windows) = &mut state {
            windows.truncate(MAX_WINDOWS);
            if let Err(e) = lock(&self.store).pace(p, windows, now) {
                eprintln!("limits: {e:#}");
            }
            if let Some(last) = slot.as_ref().filter(|r| same_account(r, windows, now))
                && account.is_none()
                && last.plan == plan
            {
                account = last.account.clone();
            }
        }
        let read = AccountLimits {
            provider: p,
            plan,
            state,
            read_at: now,
            now,
            account,
        };
        *slot = Some(read.clone());
        let mut store = lock(&self.store);
        store.limits_were_read(&read);
        store.ephemeral(EphemeralEvent::PlanLimitsChanged(read.clone()));
        read
    }

    /// Ask a process that is there for a thread; none is started or kept for this.
    async fn ask_running(&self, p: Provider) -> Option<anyhow::Result<Reading>> {
        match p {
            Provider::ClaudeCode => match self.claude.usage().await? {
                // Whether that is an API key or nobody signed in only a new one tells.
                Ok(v) if v["rate_limits_available"] == false => None,
                v => Some(v.map(|v| claude(&v))),
            },
            Provider::Codex => {
                let rpc = self.codex.running().await?;
                Some(ask_codex(&rpc).await)
            }
            Provider::OpenCode => Some(ask_opencode(&self.opencode.running()?).await),
            Provider::Grok => {
                let rpc = self.grok.running()?;
                Some(ask_grok(&rpc).await)
            }
            Provider::Antigravity => None,
        }
    }

    #[allow(clippy::disallowed_methods)]
    async fn ask_new(&self, p: Provider) -> anyhow::Result<Reading> {
        let bin = self.bin(p).map_err(|_| NOT_STARTED)?;
        let dir = crate::polish::folder(lock(&self.store).data_dir())?;
        match p {
            Provider::ClaudeCode => new_claude(&bin, &dir).await,
            Provider::OpenCode => {
                crate::defaults::with_opencode(&bin, &dir, false, async |ep| ask_opencode(ep).await)
                    .await
            }
            Provider::Codex => {
                let mut cmd = tokio::process::Command::new(&bin);
                cmd.arg("app-server").current_dir(&dir);
                let start = json!({"clientInfo": {"name": "bunshn", "title": "Bunshn",
                    "version": env!("CARGO_PKG_VERSION")}});
                with_rpc(cmd, start, async |rpc| {
                    rpc.notify("initialized", Value::Null);
                    ask_codex(rpc).await
                })
                .await
            }
            Provider::Grok => {
                let mut cmd = tokio::process::Command::new(&bin);
                cmd.args(crate::grok::spec(None).args).current_dir(&dir);
                let start = json!({"protocolVersion": 1, "clientCapabilities": {},
                    "clientInfo": {"name": "bunshn", "version": env!("CARGO_PKG_VERSION")}});
                with_rpc(cmd, start, async |rpc| ask_grok(rpc).await).await
            }
            Provider::Antigravity => new_antigravity(&bin, &dir).await,
        }
    }
}

/// `f` against a process of its own, which then ends.
async fn with_rpc(
    cmd: tokio::process::Command,
    initialize: Value,
    f: impl AsyncFnOnce(&AcpProcess) -> anyhow::Result<Reading>,
) -> anyhow::Result<Reading> {
    let rpc = AcpProcess::spawn(cmd, |_: Incoming| {}).map_err(|_| NOT_STARTED)?;
    let res = tokio::time::timeout(TIMEOUT, async {
        let init = rpc.request("initialize", initialize).await;
        init.map_err(|_| REFUSED)?;
        f(&rpc).await
    })
    .await;
    rpc.kill();
    res.unwrap_or_else(|_| Err(NO_ANSWER.into()))
}

/// At most a line or so of a name that a harness gave.
fn short(s: &str) -> String {
    let s = s.lines().next().unwrap_or_default();
    s.chars().take(200).collect()
}

// Claude Code.

/// A Claude for the question alone. Without the user's hooks, MCP servers and session files: the
/// hooks would run each time.
async fn new_claude(bin: &OsString, dir: &Path) -> anyhow::Result<Reading> {
    let mut cmd = crate::defaults::command(bin, dir);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--no-session-persistence",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ])
    .args(crate::project_trust::CLOSED)
    .stdin(Stdio::piped());
    let mut child = cmd.spawn().map_err(|_| NOT_STARTED)?;
    let _tree = crate::job::contain(&child);
    let mut stdin = child.stdin.take().expect("piped");
    let mut lines = Lines::new(BufReader::new(child.stdout.take().expect("piped")));
    let until = Instant::now() + TIMEOUT;
    let res = tokio::time::timeout_at(until.into(), async {
        for (id, subtype) in [("init", "initialize"), ("usage", "get_usage")] {
            let req = json!({"type": "control_request", "request_id": id,
                "request": {"subtype": subtype}});
            stdin.write_all(format!("{req}\n").as_bytes()).await?;
        }
        let (mut init, mut usage) = (None, None);
        while let Some(l) = lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            let r = &v["response"];
            match r["request_id"].as_str() {
                Some("init") => init = Some(r["response"].clone()),
                Some("usage") => usage = Some(claude_answer(r)?),
                _ => continue,
            }
            if let (Some(i), Some(u)) = (&init, &usage) {
                let of = &i["account"];
                if u["rate_limits_available"] == false {
                    return Ok(claude_without_plan(of));
                }
                let id = ["email", "organization"].map(|k| of[k].as_str().unwrap_or_default());
                let (plan, state, _) = claude(u);
                return Ok((plan, state, hashed(Provider::ClaudeCode, &id)));
            }
        }
        Err(NO_ANSWER.into())
    })
    .await;
    drop(stdin);
    let _ = child.kill().await;
    res.unwrap_or_else(|_| Err(NO_ANSWER.into()))
}

/// The `response` of a control response.
pub fn claude_answer(r: &Value) -> anyhow::Result<Value> {
    if r["subtype"] == "error" {
        return Err(REFUSED.into());
    }
    Ok(r["response"].clone())
}

/// `account` of Claude's `initialize` answer, when Claude has no plan limits to give.
fn claude_without_plan(account: &Value) -> Reading {
    let is = |k: &str| account[k].as_str().filter(|s| *s != "none");
    if is("apiKeySource").is_some() || is("apiProvider").is_some_and(|p| p != "firstParty") {
        (None, LimitState::None, None)
    } else if account["tokenSource"] == "none" {
        unknown("Claude Code is not signed in.")
    } else {
        unknown("Claude Code did not say.")
    }
}

fn claude(v: &Value) -> Reading {
    let plan = v["subscription_type"].as_str().map(str::to_owned);
    let all = &v["rate_limits"];
    let mut windows: Vec<LimitWindow> = Vec::new();
    for l in all["limits"].as_array().into_iter().flatten() {
        let percent = l["percent_precise"].as_f64().or(l["percent"].as_f64());
        let (Some(percent), Some(kind)) = (percent, l["kind"].as_str()) else {
            continue;
        };
        let minutes = match l["group"].as_str().unwrap_or(kind) {
            "session" => Some(300),
            "weekly" => Some(10080),
            _ => None,
        };
        let scope = &l["scope"];
        let only = ["model", "surface"].iter().find_map(|k| {
            let s = &scope[k];
            s.as_str()
                .or(s["display_name"].as_str())
                .or(s["id"].as_str())
        });
        let mut w = window(minutes, &kind.replace('_', " "), percent);
        w.resets_at = l["resets_at"].as_str().and_then(rfc3339);
        if let Some(only) = only {
            limit_to(&mut w, only);
        }
        windows.push(w);
    }
    for (key, minutes) in [("five_hour", 300), ("seven_day", 10080)] {
        let l = &all[key];
        let percent = l["utilization_precise"]
            .as_f64()
            .or(l["utilization"].as_f64());
        let there = |w: &LimitWindow| w.minutes == Some(minutes) && w.models.is_empty();
        if let Some(percent) = percent
            && !windows.iter().any(there)
        {
            let mut w = window(Some(minutes), "", percent);
            w.resets_at = l["resets_at"].as_str().and_then(rfc3339);
            windows.push(w);
        }
    }
    if windows.is_empty() {
        return (plan, unknown("Claude Code named no limit.").1, None);
    }
    windows.sort_by_key(|w| w.minutes.unwrap_or(u32::MAX));
    (plan, LimitState::Known(windows), None)
}

// Codex.

async fn ask_codex(rpc: &AcpProcess) -> anyhow::Result<Reading> {
    let ask = async |method: &str| {
        tokio::time::timeout(TIMEOUT, rpc.request(method, json!({})))
            .await
            .map_err(|_| NO_ANSWER)
    };
    match ask("account/rateLimits/read").await? {
        Ok(v) => Ok(codex(&v)),
        Err(_) => match ask("account/read").await? {
            Ok(a) => Ok(codex_without_plan(&a).unwrap_or_else(|| failed(&REFUSED.into()))),
            Err(_) => Err(REFUSED.into()),
        },
    }
}

/// `account/read`, when Codex gave no limits.
fn codex_without_plan(v: &Value) -> Option<Reading> {
    match v["account"]["type"].as_str() {
        Some("chatgpt") => None,
        Some(_) => Some((None, LimitState::None, None)),
        // A model provider of the user's own.
        None if v["requiresOpenaiAuth"] == false => Some((None, LimitState::None, None)),
        None => Some(unknown("Codex is not signed in.")),
    }
}

fn codex(v: &Value) -> Reading {
    let main = &v["rateLimits"];
    let buckets: Vec<&Value> = match v["rateLimitsByLimitId"].as_object() {
        Some(m) if !m.is_empty() => m.values().collect(),
        _ => vec![main],
    };
    let mut windows = Vec::new();
    for b in buckets {
        let from = windows.len();
        for key in ["primary", "secondary"] {
            let l = &b[key];
            let Some(percent) = l["usedPercent"].as_f64() else {
                continue;
            };
            let minutes = l["windowDurationMins"].as_u64();
            let minutes = minutes.and_then(|m| u32::try_from(m).ok());
            let mut w = window(minutes, "limit", percent);
            w.resets_at = l["resetsAt"].as_i64().and_then(|s| s.checked_mul(1000));
            // A quota of its own, beside the one of all other models.
            let id = b["limitId"].as_str().unwrap_or("codex");
            if id != "codex" {
                let slug = b["normalModelSlug"].as_str();
                limit_to(&mut w, b["limitName"].as_str().or(slug).unwrap_or(id));
                w.models.extend(slug.map(str::to_owned));
            }
            windows.push(w);
        }
        // Codex says that one is reached, not which.
        if b["rateLimitReachedType"].is_string()
            && !windows[from..].iter().any(|w| w.full)
            && let Some(w) = windows[from..].iter_mut().max_by_key(|w| w.used)
        {
            w.full = true;
        }
    }
    let plan = main["planType"].as_str().map(str::to_owned);
    if windows.is_empty() {
        return (plan, unknown("Codex named no limit.").1, None);
    }
    let account = hashed(
        Provider::Codex,
        &[v["accountId"].as_str().unwrap_or_default()],
    );
    (plan, LimitState::Known(windows), account)
}

// OpenCode.

async fn ask_opencode(ep: &crate::http::Endpoint) -> anyhow::Result<Reading> {
    let v = ep.request("GET", "/api/experimental/usage/limits", None, &[]);
    Ok(opencode(&v.await?))
}

/// What the client makes of it depends on the thread's model: only those of OpenCode's own
/// providers (`opencode`, `opencode-go`) count.
fn opencode(v: &Value) -> Reading {
    let v = &v["data"];
    if v.is_null() {
        return unknown("OpenCode is not signed in to its Console.");
    }
    let mut windows = Vec::new();
    for (key, minutes, name) in [
        ("rolling", Some(300), ""),
        ("weekly", Some(10080), ""),
        ("monthly", None, "month"),
    ] {
        let l = &v["go"][key];
        if let Some(percent) = l["percent"].as_f64() {
            let mut w = window(minutes, name, percent);
            w.full |= l["limited"] == true;
            w.resets_at = l["resetsAt"].as_i64();
            w.models = vec!["opencode-go/".into()];
            windows.push(w);
        }
    }
    for b in v["budgets"].as_array().into_iter().flatten() {
        let (Some(limit), Some(spent)) = (b["limit"].as_f64(), b["spent"].as_f64()) else {
            continue;
        };
        let percent = if limit > 0.0 {
            spent / limit * 100.0
        } else {
            100.0
        };
        let mut w = window(None, "budget", percent);
        w.long = format!("Budget ${limit}");
        w.resets_at = b["resetsAt"].as_i64();
        w.models = if b["coverage"] == "all" {
            vec!["opencode/".into()]
        } else {
            let models = b["models"].as_array().into_iter().flatten();
            models
                .filter_map(|m| {
                    let (p, id) = (m["providerID"].as_str()?, m["modelID"].as_str()?);
                    Some(format!("{p}/{id}"))
                })
                .take(100)
                .collect()
        };
        // None named is not the same as all of them.
        if !w.models.is_empty() {
            windows.push(w);
        }
    }
    (None, LimitState::Known(windows), None)
}

// Grok Build. From its source only, not tried: Grok is not installed on the machine this was
// written on.

async fn ask_grok(rpc: &AcpProcess) -> anyhow::Result<Reading> {
    let ask = async |method: &str| {
        tokio::time::timeout(TIMEOUT, rpc.request(method, json!({})))
            .await
            .map_err(|_| NO_ANSWER)
    };
    let mut answer = ask("x.ai/billing").await?;
    // ACP's own spelling of a method that is not part of it.
    if answer.as_ref().is_err_and(|e| e.code == -32601) {
        answer = ask("_x.ai/billing").await?;
    }
    Ok(grok(&answer.map_err(|_| REFUSED)?))
}

fn grok(v: &Value) -> Reading {
    let plan = v["subscription_tier"].as_str().map(str::to_owned);
    let c = &v["config"];
    // Zeros can be left out, so nothing used cannot be told from not said: unknown.
    let of = |k: &str| c[k]["val"].as_f64();
    let percent = c["creditUsagePercent"].as_f64().or_else(|| {
        let limit = of("monthlyLimit").filter(|l| *l > 0.0)?;
        Some(of("used")? / limit * 100.0)
    });
    let Some(percent) = percent else {
        return (plan, unknown("Grok did not say.").1, None);
    };
    let period = &c["currentPeriod"];
    let kind = period["type"].as_str().unwrap_or_default();
    let (minutes, name) = if kind.ends_with("WEEKLY") {
        (Some(10080), "week")
    } else {
        (None, "month")
    };
    let mut w = window(minutes, name, percent);
    w.short = name.into();
    let end = period["end"].as_str().or(c["billingPeriodEnd"].as_str());
    w.resets_at = end.and_then(rfc3339);
    (plan, LimitState::Known(vec![w]), None)
}

// Antigravity.

/// Runs `agy -p /usage --output-format json`, which returns the account's quota groups without
/// invoking a model (`num_turns: 0`).
async fn new_antigravity(bin: &OsString, dir: &Path) -> anyhow::Result<Reading> {
    let mut cmd = crate::defaults::command(bin, dir);
    cmd.args(["-p", "/usage", "--output-format", "json"]);
    let out = tokio::time::timeout(TIMEOUT, crate::job::output(cmd))
        .await
        .map_err(|_| NO_ANSWER)?
        .map_err(|_| NOT_STARTED)?;
    if !out.status.success() {
        return Err(REFUSED.into());
    }
    let v: Value = serde_json::from_slice(&out.stdout).map_err(|_| NO_ANSWER)?;
    Ok(antigravity(&v))
}

fn agy_group_label(name: &str) -> &str {
    let name = name.trim();
    name.strip_suffix(" Models")
        .or_else(|| name.strip_suffix(" models"))
        .unwrap_or(name)
}

/// Match tokens for an Antigravity quota group: family words from its title plus the display names
/// listed after `:` in its description.
fn agy_group_models(name: &str, description: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |s: &str| {
        let s: String = s.trim().chars().take(60).collect();
        if !s.is_empty() && !out.iter().any(|m: &String| m.eq_ignore_ascii_case(&s)) {
            out.push(s);
        }
    };
    for word in name.split(|c: char| !c.is_alphanumeric()) {
        if word.len() >= 3
            && !matches!(
                word.to_ascii_lowercase().as_str(),
                "model" | "models" | "and" | "the" | "for" | "with" | "other" | "all"
            )
        {
            push(word);
        }
    }
    if let Some((_, list)) = description.and_then(|d| d.split_once(':')) {
        for item in list.split(',') {
            push(item);
        }
    }
    out
}

fn antigravity(v: &Value) -> Reading {
    if v["status"].as_str().is_some_and(|s| s != "SUCCESS") {
        // Its own words of an error are not for the clients.
        return failed(&REFUSED.into());
    }
    let groups = v["command"]["data"]["groups"].as_array();
    let multi = groups.is_some_and(|g| g.len() > 1);
    let mut windows = Vec::new();
    for g in groups.into_iter().flatten() {
        let group_name = g["name"].as_str().unwrap_or_default();
        let label = agy_group_label(group_name);
        let models = if multi {
            agy_group_models(group_name, g["description"].as_str())
        } else {
            Vec::new()
        };
        let from = windows.len();
        for b in g["buckets"].as_array().into_iter().flatten() {
            let Some(rem) = b["remaining_fraction"].as_f64() else {
                continue;
            };
            let percent = ((1.0 - rem) * 100.0).clamp(0.0, 100.0);
            let raw_win = b["window"].as_str().unwrap_or_default();
            let (minutes, fallback) = match raw_win {
                "5h" => (Some(300), ""),
                "weekly" => (Some(10080), ""),
                "daily" => (Some(1440), ""),
                other if !other.is_empty() => (None, other),
                _ => (None, b["name"].as_str().unwrap_or("limit")),
            };
            let mut w = window(minutes, fallback, percent);
            w.resets_at = b["reset_time"]
                .as_str()
                .and_then(rfc3339)
                .filter(|&ms| ms > 0);
            if multi && !label.is_empty() {
                limit_to(&mut w, label);
                if !models.is_empty() {
                    w.models = models.clone();
                }
            }
            windows.push(w);
        }
        windows[from..].sort_by_key(|w| w.minutes.unwrap_or(u32::MAX));
    }
    if windows.is_empty() {
        return unknown("Antigravity named no limit.");
    }
    (None, LimitState::Known(windows), None)
}

/// A window of `minutes`, named by its length, else `name`.
fn window(minutes: Option<u32>, name: &str, percent: f64) -> LimitWindow {
    let (short, long) = match minutes {
        Some(m) if m > 0 && m % 1440 == 0 => {
            let d = m / 1440;
            (
                format!("{d}d"),
                format!("{d} day{}", if d == 1 { "" } else { "s" }),
            )
        }
        Some(m) if m > 0 && m % 60 == 0 => (format!("{}h", m / 60), format!("{}-hour", m / 60)),
        Some(m) if m > 0 => (format!("{m}m"), format!("{m}-minute")),
        _ => {
            let name = crate::plan::short(name);
            let mut long = name.clone();
            if let Some(c) = long.get_mut(..1) {
                c.make_ascii_uppercase();
            }
            (name, long)
        }
    };
    let used = (percent * 10.0).round().clamp(0.0, 100_000.0) as u32;
    LimitWindow {
        short,
        long,
        used,
        full: percent >= 100.0,
        resets_at: None,
        minutes: minutes.filter(|m| *m > 0),
        models: Vec::new(),
        full_at: None,
    }
}

/// Make it count for the model called `only` alone.
fn limit_to(w: &mut LimitWindow, only: &str) {
    let only: String = only.chars().take(60).collect();
    w.short = format!("{} {only}", w.short);
    w.long = format!("{}, {only}", w.long);
    w.models = vec![only];
}

fn rfc3339(s: &str) -> Option<i64> {
    let t = chrono::DateTime::parse_from_rfc3339(s).ok()?;
    Some(t.timestamp_millis())
}

#[cfg(test)]
mod tests {
    use super::*;

    macro_rules! fixture {
        ($name:literal) => {
            serde_json::from_str::<Value>(include_str!(concat!("../tests/fixtures/", $name)))
                .unwrap()
        };
    }

    fn known(r: Reading) -> Vec<LimitWindow> {
        match r.1 {
            LimitState::Known(w) => w,
            s => panic!("{s:?}"),
        }
    }

    fn named(w: &[LimitWindow]) -> Vec<(&str, &str, u32)> {
        w.iter()
            .map(|w| (w.short.as_str(), w.long.as_str(), w.used))
            .collect()
    }

    fn why(r: Reading) -> String {
        match r.1 {
            LimitState::Unknown(why) => why,
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn claude_answers() {
        let mut v = fixture!("claude/usage.json");
        let (plan, ..) = claude(&v);
        assert_eq!(plan.as_deref(), Some("max"));
        let w = known(claude(&v));
        assert_eq!(
            named(&w),
            [("7d", "7 days", 144), ("7d Fable", "7 days, Fable", 19)]
        );
        assert_eq!(w[0].resets_at, Some(1_798_660_800_000));
        assert!(w[0].models.is_empty());
        assert_eq!(w[1].models, ["Fable"]);
        // The 5-hour one, which that account did not have.
        v["rate_limits"]["five_hour"] =
            json!({"utilization": 100, "resets_at": "2026-12-26T16:40:00Z"});
        let w = known(claude(&v));
        assert_eq!((w[0].short.as_str(), w[0].full), ("5h", true));
        assert_eq!(w.len(), 3);
        // A plan that names no limit is not one without limits.
        v["rate_limits"] = Value::Null;
        assert!(why(claude(&v)).contains("named no limit"));
    }

    #[test]
    fn claude_without_a_plan() {
        let key = json!({"tokenSource": "claude.ai", "apiKeySource": "ANTHROPIC_API_KEY",
            "apiProvider": "firstParty"});
        assert_eq!(claude_without_plan(&key).1, LimitState::None);
        let cloud = json!({"apiProvider": "bedrock"});
        assert_eq!(claude_without_plan(&cloud).1, LimitState::None);
        let out = json!({"tokenSource": "none", "apiProvider": "firstParty"});
        assert!(why(claude_without_plan(&out)).ends_with(bunshn_protocol::NOT_SIGNED_IN));
        assert!(why(claude_without_plan(&Value::Null)).contains("did not say"));
        let old = json!({"subtype": "error", "error": "Unsupported control request"});
        let e = claude_answer(&old).unwrap_err();
        assert_eq!(why(failed(&e)), REFUSED.0);
    }

    #[test]
    fn what_a_harness_says_of_an_error_stays_here() {
        let e = anyhow::anyhow!("C:/Users/someone: token of a@b.example expired");
        assert_eq!(why(failed(&e)), NO_ANSWER.0);
        assert_eq!(why(failed(&e.context(NOT_STARTED))), NOT_STARTED.0);
    }

    #[test]
    fn codex_answers() {
        let mut v = fixture!("codex/rate_limits.json");
        let w = known(codex(&v));
        assert_eq!(named(&w), [("1d", "1 day", 920), ("7d", "7 days", 180)]);
        assert_eq!(w[0].resets_at, Some(1_798_303_515_000));
        assert!(!w[0].full);
        // Reached at 92%: Codex's word counts, not the number.
        v["rateLimitsByLimitId"]["codex"]["rateLimitReachedType"] = json!("rate_limit_reached");
        let w = known(codex(&v));
        assert_eq!((w[0].full, w[1].full), (true, false));
        // A quota of one model.
        v["rateLimitsByLimitId"]["spark"] = json!({"limitId": "spark", "limitName": "Spark",
            "normalModelSlug": "gpt-spark", "primary": {"usedPercent": 5, "windowDurationMins": 300}});
        let w = known(codex(&v));
        let spark = w.iter().find(|w| w.short == "5h Spark").unwrap();
        assert_eq!(spark.models, ["Spark", "gpt-spark"]);

        let key = json!({"account": {"type": "apiKey"}, "requiresOpenaiAuth": true});
        assert_eq!(codex_without_plan(&key).unwrap().1, LimitState::None);
        let out = json!({"account": null, "requiresOpenaiAuth": true});
        assert!(why(codex_without_plan(&out).unwrap()).ends_with(bunshn_protocol::NOT_SIGNED_IN));
        let plan = json!({"account": {"type": "chatgpt"}});
        assert!(codex_without_plan(&plan).is_none());
    }

    #[test]
    fn opencode_answers() {
        let mut v = fixture!("opencode/usage_limits.json");
        let w = known(opencode(&v));
        assert_eq!(named(&w), [("budget", "Budget $50", 15)]);
        assert_eq!(w[0].models, ["opencode/"]);
        v["data"]["go"] = json!({
            "rolling": {"percent": 30, "limited": false, "resetsAt": 1},
            "weekly": {"percent": 99.5, "limited": true, "resetsAt": 2},
            "monthly": {"percent": 1, "limited": false, "resetsAt": 3}});
        let w = known(opencode(&v));
        assert_eq!(
            named(&w)[..3],
            [
                ("5h", "5-hour", 300),
                ("7d", "7 days", 995),
                ("month", "Month", 10)
            ]
        );
        assert!(w[1].full);
        assert!(why(opencode(&json!({"data": null}))).contains("not signed in"));
    }

    #[test]
    fn grok_answers() {
        let v = json!({"config": {"creditUsagePercent": 42.5, "currentPeriod": {
            "type": "USAGE_PERIOD_TYPE_WEEKLY", "end": "2026-12-30T20:00:00Z"}},
            "subscription_tier": "SuperGrok"});
        let w = known(grok(&v));
        assert_eq!(named(&w), [("week", "7 days", 425)]);
        assert_eq!(w[0].resets_at, Some(1_798_660_800_000));
        let v = json!({"config": {"monthlyLimit": {"val": 1000}, "used": {"val": 900}}});
        assert_eq!(named(&known(grok(&v))), [("month", "Month", 900)]);
        // Left out may mean zero, or not said.
        assert!(why(grok(&json!({"config": {}}))).contains("did not say"));
    }

    #[test]
    fn antigravity_answers() {
        let mut v = fixture!("antigravity/usage.json");
        let w = known(antigravity(&v));
        assert_eq!(
            named(&w),
            [
                ("5h Gemini", "5-hour, Gemini", 64),
                ("7d Gemini", "7 days, Gemini", 229),
                ("5h Claude and GPT", "5-hour, Claude and GPT", 0),
                ("7d Claude and GPT", "7 days, Claude and GPT", 0),
            ]
        );
        assert!(w[0].resets_at.is_some());
        assert!(w[1].resets_at.is_some());
        // Unix epoch 0 means no active window yet, not an already-expired reset.
        assert_eq!(w[2].resets_at, None);
        assert_eq!(w[3].resets_at, None);
        let gemini = bunshn_client::limits::Model {
            id: Some("gemini-4-neon"),
            name: Some("Gemini Neon"),
        };
        let orch = bunshn_client::limits::Model {
            id: Some("gemini-pro-orchestrator"),
            name: None,
        };
        let claude = bunshn_client::limits::Model {
            id: Some("claude-opus-5-5"),
            name: Some("Claude Opus 5.5"),
        };
        assert!(bunshn_client::limits::counts(&w[0], gemini));
        assert!(bunshn_client::limits::counts(&w[0], orch));
        assert!(!bunshn_client::limits::counts(&w[0], claude));
        assert!(bunshn_client::limits::counts(&w[2], claude));
        assert!(!bunshn_client::limits::counts(&w[2], gemini));
        // A single group applies to every model without suffixing the label.
        v["command"]["data"]["groups"]
            .as_array_mut()
            .unwrap()
            .truncate(1);
        v["command"]["data"]["groups"][0]["buckets"][0]["remaining_fraction"] = json!(0.0);
        let w = known(antigravity(&v));
        assert_eq!(named(&w), [("5h", "5-hour", 64), ("7d", "7 days", 1000)]);
        assert!(w[0].models.is_empty() && w[1].full);
        // Its own words of an error stay out: they can name an account.
        let err = json!({"status": "ERROR", "response": "a@b.c is not signed in"});
        assert_eq!(why(antigravity(&err)), REFUSED.0);
        assert!(why(antigravity(&json!({"status": "SUCCESS"}))).contains("named no limit"));
    }

    /// Run with `cargo test -p bunshn-server --lib -- --ignored real_antigravity_limits --nocapture`.
    #[tokio::test]
    #[ignore]
    async fn real_antigravity_limits() {
        let dir = crate::temp::temp_dir("agy-limits");
        let bin = crate::antigravity::spec(None).bin;
        let reading = new_antigravity(&bin, &dir).await.unwrap();
        eprintln!("antigravity limits: {reading:?}");
        assert!(
            matches!(reading.1, LimitState::Known(ref w) if !w.is_empty()),
            "expected quota windows from agy -p /usage: {reading:?}"
        );
    }

    #[test]
    fn another_account_has_other_resets() {
        let at = |short: &str, resets_at| LimitWindow {
            short: short.into(),
            resets_at,
            ..window(Some(300), "", 10.0)
        };
        let last = AccountLimits {
            provider: Provider::ClaudeCode,
            plan: None,
            state: LimitState::Known(vec![at("5h", Some(50)), at("7d", Some(9_000_000))]),
            read_at: 1,
            now: 1,
            account: Some("a".into()),
        };
        let same = |w: &[LimitWindow]| same_account(&last, w, 100);
        // The 5-hour one was reset since.
        assert!(same(&[at("5h", None), at("7d", Some(9_020_000))]));
        assert!(!same(&[at("5h", Some(50)), at("7d", Some(20_000_000))]));
        assert!(!same(&[at("5h", Some(50))]));
        // All were, so it can be anybody's.
        let later = [at("5h", None), at("7d", Some(19_000_000))];
        assert!(!same_account(&last, &later, 10_000_000));
    }

    #[test]
    fn when_to_ask_again() {
        let mut r = AccountLimits {
            provider: Provider::Codex,
            plan: None,
            state: LimitState::Known(vec![window(Some(300), "", 10.0)]),
            read_at: 1_000_000,
            now: 0,
            account: None,
        };
        let at = |min: i64| 1_000_000 + min * 60_000;
        let ten = Some(Duration::from_secs(10));
        assert!(fresh(&r, None, at(4)));
        assert!(!fresh(&r, None, at(6)));
        assert!(!fresh(&r, ten, at(1)));
        assert!(fresh(&r, ten, at(0) + 5000));
        // A clock set back does not keep it for ever.
        assert!(!fresh(&r, None, at(-60)));
        // The limit was reset since.
        let LimitState::Known(w) = &mut r.state else {
            unreachable!()
        };
        w[0].resets_at = Some(at(2));
        assert!(fresh(&r, None, at(1)));
        assert!(!fresh(&r, None, at(3)));
        r.state = LimitState::None;
        assert!(fresh(&r, None, at(20)));
    }
}
