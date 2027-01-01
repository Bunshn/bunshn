//! What each harness runs when no model or effort is picked (`Request::HarnessDefault`), asked
//! of the harness itself: Claude's `initialize` and `get_settings` control requests, Codex
//! `config/read` then `model/list`, a short-lived `opencode serve`'s `/api/model/default`,
//! `grok models` plus Grok's model cache, and `agy -p /model`. Cached for a while.

use crate::limited::Lines;
use std::{
    collections::HashMap,
    ffi::OsString,
    path::Path,
    process::Stdio,
    sync::Mutex,
    time::{Duration, Instant},
};

use bunshn_protocol::{ModelInfo, Provider};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncWriteExt, BufReader},
    process::Command,
};

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const KEEP: Duration = Duration::from_secs(600);

/// The default model and effort (the harness's own word).
pub type Default = (Option<ModelInfo>, Option<String>);

#[derive(std::default::Default)]
pub struct Defaults(Mutex<HashMap<&'static str, (Instant, Default)>>);

impl Defaults {
    pub fn cached(&self, p: Provider) -> Option<Default> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.get(key(p))
            .filter(|(at, _)| at.elapsed() < KEEP)
            .map(|(_, d)| d.clone())
    }

    pub fn store(&self, p: Provider, d: Default) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(key(p), (Instant::now(), d));
    }
}

#[allow(clippy::disallowed_methods)]
pub(crate) fn command(bin: &OsString, dir: &Path) -> Command {
    let mut cmd = Command::new(bin);
    cmd.current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    crate::job::prepare(&mut cmd);
    crate::job::skip_current_dir(&mut cmd);
    cmd
}

/// Claude Code: `get_settings`' `applied` model and effort, named from `initialize`'s models.
pub async fn claude(bin: &OsString, dir: &Path) -> anyhow::Result<Default> {
    let (init, settings) = claude_answers(bin, dir).await?;
    Ok(parse_claude(&init, &settings))
}

/// Claude's `initialize` and `get_settings` answers (`Null` from a version without the second).
/// Without the user's hooks and MCP servers, and without the extra mode.
pub(crate) async fn claude_answers(bin: &OsString, dir: &Path) -> anyhow::Result<(Value, Value)> {
    let mut cmd = command(bin, dir);
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--settings",
        r#"{"disableAllHooks":true,"ultracode":false}"#,
    ])
    .args(crate::project_trust::CLOSED)
    .stdin(Stdio::piped());
    let mut child = cmd.spawn()?;
    let _tree = crate::job::contain(&child);
    let mut stdin = child.stdin.take().expect("piped");
    for (id, subtype) in [("init", "initialize"), ("settings", "get_settings")] {
        let req = json!({"type": "control_request", "request_id": id,
            "request": {"subtype": subtype}});
        stdin.write_all(format!("{req}\n").as_bytes()).await?;
    }
    let mut lines = Lines::new(BufReader::new(child.stdout.take().expect("piped")));
    let res = tokio::time::timeout(PROBE_TIMEOUT, async {
        let (mut init, mut settings) = (None, None);
        while let Some(l) = lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            if v["type"] != "control_response" {
                continue;
            }
            let r = v["response"]["response"].clone();
            match v["response"]["request_id"].as_str() {
                Some("init") => init = Some(r),
                // Older versions lack get_settings: fall back to initialize alone.
                _ => settings = Some(r),
            }
            if let (Some(i), Some(s)) = (&init, &settings) {
                return Ok((i.clone(), s.clone()));
            }
        }
        anyhow::bail!("claude closed before answering")
    })
    .await;
    drop(stdin);
    let _ = child.kill().await;
    res?
}

fn parse_claude(init: &Value, settings: &Value) -> Default {
    let applied = &settings["applied"];
    let effort = applied["effort"].as_str().map(str::to_owned);
    let models = init["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let def = models.iter().find(|m| m["value"] == "default");
    let Some(id) = applied["model"]
        .as_str()
        .or_else(|| def?["resolvedModel"].as_str())
    else {
        return (None, effort);
    };
    let name = models
        .iter()
        .find(|m| m["value"] != "default" && m["resolvedModel"] == id)
        .and_then(|m| m["displayName"].as_str())
        .unwrap_or(id);
    let model = ModelInfo {
        id: id.to_owned(),
        name: name.to_owned(),
    };
    (Some(model), effort)
}

/// Grok Build: `grok models` prints "Default model: <id>"; its effort is in Grok's model cache.
pub async fn grok(bin: &OsString, dir: &Path) -> anyhow::Result<Default> {
    let mut cmd = command(bin, dir);
    cmd.arg("models");
    let out = tokio::time::timeout(PROBE_TIMEOUT, crate::job::output(cmd)).await??;
    let Some(id) = parse_grok(&String::from_utf8_lossy(&out.stdout)) else {
        return Ok((None, None));
    };
    // shortcut: reads ~/.grok/models_cache.json directly; switch if grok ever prints it.
    let cache = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .and_then(|h| std::fs::read(std::path::Path::new(&h).join(".grok/models_cache.json")).ok())
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .unwrap_or_default();
    let info = &cache["models"][&id]["info"];
    let name = info["name"].as_str().unwrap_or(&id).to_owned();
    let effort = info["reasoning_effort"].as_str().map(str::to_owned);
    Ok((Some(ModelInfo { id, name }), effort))
}

fn parse_grok(out: &str) -> Option<String> {
    let id = out
        .lines()
        .find_map(|l| l.trim().strip_prefix("Default model:"))?
        .trim();
    (!id.is_empty()).then(|| id.to_owned())
}

/// OpenCode: a private `opencode serve` answers `/api/model/default`, then exits. No effort:
/// without a variant the provider decides.
pub async fn opencode(bin: &OsString, dir: &Path) -> anyhow::Result<Default> {
    with_opencode(bin, dir, false, async |ep| {
        // Null until its providers have loaded (a few seconds); OpenCode's own clients poll
        // it the same way.
        let until = Instant::now() + Duration::from_secs(15);
        loop {
            let v = ep.request("GET", "/api/model/default", None, &[]).await?;
            if let Some(m) = parse_opencode(&v) {
                return Ok((Some(m), None));
            }
            if Instant::now() > until {
                return Ok((None, None));
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
}

/// Run `f` against a private `opencode serve` in `dir` once it listens, then stop it. Unless `open`
/// it has nothing of a project.
pub(crate) async fn with_opencode<T>(
    bin: &OsString,
    dir: &Path,
    open: bool,
    f: impl AsyncFnOnce(&crate::http::Endpoint) -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let password = uuid::Uuid::new_v4().simple().to_string();
    let mut cmd = command(bin, dir);
    cmd.args(["serve", "--hostname", "127.0.0.1", "--port", "0"])
        .env("OPENCODE_SERVER_PASSWORD", &password);
    if !open {
        cmd.envs(crate::project_trust::OPENCODE_CLOSED);
    }
    let mut child = cmd.spawn()?;
    let _tree = crate::job::contain(&child);
    let mut lines = Lines::new(BufReader::new(child.stdout.take().expect("piped")));
    let auth = format!(
        "Basic {}",
        crate::http::base64(format!("opencode:{password}").as_bytes())
    );
    let res = tokio::time::timeout(PROBE_TIMEOUT, async {
        while let Some(l) = lines.next_line().await? {
            if let Some(port) = crate::http::listening_port(&l) {
                return f(&crate::http::Endpoint { port, auth }).await;
            }
        }
        anyhow::bail!("opencode serve exited before listening")
    })
    .await;
    let _ = child.kill().await;
    res?
}

fn parse_opencode(v: &Value) -> Option<ModelInfo> {
    let m = &v["data"];
    let (p, id) = (m["providerID"].as_str()?, m["id"].as_str()?);
    Some(ModelInfo {
        id: format!("{p}/{id}"),
        name: m["name"].as_str().unwrap_or(id).to_owned(),
    })
}

/// Codex: the configured `model` and `model_reasoning_effort`, else what `model/list` marks as
/// default (and that model's default effort).
pub fn parse_codex(config: &Value, list: &Value) -> Default {
    let config = &config["config"];
    let models = list["data"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    let id = config["model"]
        .as_str()
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let d = models.iter().find(|m| m["isDefault"] == true)?;
            d["id"].as_str().or(d["model"].as_str())
        });
    let Some(id) = id else {
        return (None, None);
    };
    let listed = models.iter().find(|m| m["id"] == id || m["model"] == id);
    let effort = config["model_reasoning_effort"]
        .as_str()
        .or_else(|| listed?["defaultReasoningEffort"].as_str())
        .map(str::to_owned);
    let name = listed
        .and_then(|m| m["displayName"].as_str())
        .unwrap_or(id)
        .to_owned();
    let model = ModelInfo {
        id: id.to_owned(),
        name,
    };
    (Some(model), effort)
}

/// Antigravity: `agy -p /model` prints `<slug>\t<Display Name>` for the active default model.
pub async fn antigravity(bin: &OsString, dir: &Path) -> anyhow::Result<Default> {
    let mut cmd = command(bin, dir);
    cmd.args(["-p", "/model"]);
    let out = tokio::time::timeout(PROBE_TIMEOUT, crate::job::output(cmd)).await??;
    Ok(parse_antigravity(&String::from_utf8_lossy(&out.stdout)))
}

fn parse_antigravity(out: &str) -> Default {
    let Some((raw_id, raw_name)) = out.lines().find_map(|l| l.trim().split_once('\t')) else {
        return (None, None);
    };
    let (raw_id, raw_name) = (raw_id.trim(), raw_name.trim());
    if raw_id.is_empty() {
        return (None, None);
    }
    const EFFORTS: [(&str, &[&str]); 5] = [
        ("low", &[" (Low)"]),
        ("medium", &[" (Medium)"]),
        ("high", &[" (High)"]),
        ("xhigh", &[" (XHigh)", " (Extra)"]),
        ("max", &[" (Max)"]),
    ];
    for (effort, labels) in EFFORTS {
        let slug_suffix = format!("-{effort}");
        if let Some(id) = raw_id.strip_suffix(&slug_suffix) {
            let name = labels
                .iter()
                .find_map(|l| raw_name.strip_suffix(l))
                .unwrap_or(raw_name);
            return (
                Some(ModelInfo {
                    id: id.to_owned(),
                    name: name.to_owned(),
                }),
                Some(effort.to_owned()),
            );
        }
    }
    (
        Some(ModelInfo {
            id: raw_id.to_owned(),
            name: if raw_name.is_empty() {
                raw_id.to_owned()
            } else {
                raw_name.to_owned()
            },
        }),
        None,
    )
}

pub(crate) fn key(p: Provider) -> &'static str {
    match p {
        Provider::ClaudeCode => "claude",
        Provider::OpenCode => "opencode",
        Provider::Codex => "codex",
        Provider::Grok => "grok",
        Provider::Antigravity => "antigravity",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_each_harness() {
        let init = json!({"models": [
            {"value": "default", "resolvedModel": "claude-opus-5-5", "displayName": "Default"},
            {"value": "opus", "resolvedModel": "claude-opus-5-5", "displayName": "Opus 5.5"},
            {"value": "haiku", "resolvedModel": "claude-haiku-5-5", "displayName": "Haiku 5.5"},
        ]});
        let settings = json!({"applied": {"model": "claude-haiku-5-5", "effort": "medium"}});
        let (m, e) = parse_claude(&init, &settings);
        assert_eq!(m.unwrap().name, "Haiku 5.5");
        assert_eq!(e.as_deref(), Some("medium"));
        // Without get_settings: initialize's default.
        let (m, e) = parse_claude(&init, &Value::Null);
        assert_eq!(m.unwrap().name, "Opus 5.5");
        assert_eq!(e, None);

        let g = parse_grok("You are not authenticated.\n\nDefault model: grok-4.7\n");
        assert_eq!(g.as_deref(), Some("grok-4.7"));

        let o = parse_opencode(&json!({"data": {"id": "m1", "providerID": "p", "name": "M One"}}))
            .unwrap();
        assert_eq!((o.id.as_str(), o.name.as_str()), ("p/m1", "M One"));
        assert!(parse_opencode(&json!({"data": null})).is_none());

        let list = json!({"data": [
            {"id": "a", "displayName": "A", "isDefault": false, "defaultReasoningEffort": "low"},
            {"id": "b", "displayName": "B", "isDefault": true, "defaultReasoningEffort": "medium"},
        ]});
        let (m, e) = parse_codex(&json!({"config": {}}), &list);
        assert_eq!(
            (m.unwrap().name.as_str(), e.as_deref()),
            ("B", Some("medium"))
        );
        let set = json!({"config": {"model": "a", "model_reasoning_effort": "ultra"}});
        let (m, e) = parse_codex(&set, &list);
        assert_eq!(
            (m.unwrap().name.as_str(), e.as_deref()),
            ("A", Some("ultra"))
        );

        let (m, e) = parse_antigravity("gemini-4-neon-high\tGemini Neon (High)\n");
        let m = m.unwrap();
        assert_eq!(
            (m.id.as_str(), m.name.as_str(), e.as_deref()),
            ("gemini-4-neon", "Gemini Neon", Some("high"))
        );
        let (m, e) = parse_antigravity("gemini-4-neon-xhigh\tGemini Neon (XHigh)\n");
        let m = m.unwrap();
        assert_eq!(
            (m.id.as_str(), m.name.as_str(), e.as_deref()),
            ("gemini-4-neon", "Gemini Neon", Some("xhigh"))
        );
        let (m, e) = parse_antigravity("gemini-pro-orchestrator-neon\tOrchestrator (Neon)\n");
        let m = m.unwrap();
        assert_eq!(
            (m.id.as_str(), m.name.as_str(), e),
            ("gemini-pro-orchestrator-neon", "Orchestrator (Neon)", None)
        );
    }
}

#[cfg(test)]
mod real {
    /// `cargo test -p bunshn-server --lib -- --ignored real_defaults --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_defaults() {
        let dir = crate::temp::temp_dir("defaults");
        let (claude, grok, opencode, agy) = (
            "claude".into(),
            "grok".into(),
            "opencode".into(),
            "agy".into(),
        );
        println!("claude {:?}", super::claude(&claude, &dir).await);
        println!("grok {:?}", super::grok(&grok, &dir).await);
        println!("opencode {:?}", super::opencode(&opencode, &dir).await);
        println!("antigravity {:?}", super::antigravity(&agy, &dir).await);
    }

    /// Each installed harness's models, levels and extra mode. Sends no prompt.
    /// `cargo test -p bunshn-server --lib -- --ignored real_models --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_models() {
        use std::sync::{Arc, Mutex};

        let dir = crate::temp::temp_dir("models");
        let store = crate::store::Store::open(&dir.join("t.db")).unwrap();
        let store = Arc::new(Mutex::new(store));
        let claude = crate::claude::resolve_bin();
        let opencode = crate::opencode::spec(None).bin;
        let codex = crate::codex::CodexAdapter::new(store, crate::codex::resolve(None));
        for (name, list) in [
            ("claude", crate::models::claude(&claude, &dir).await),
            ("codex", crate::models::codex(&codex).await),
            ("opencode", crate::models::opencode(&opencode, &dir).await),
        ] {
            let list = match list {
                Ok(list) => list,
                Err(e) => {
                    println!("{name}: {e:#}");
                    continue;
                }
            };
            println!("{name}: {} models", list.models.len());
            for m in list.models {
                let efforts = m.efforts.map(|l| {
                    let words: Vec<String> = l.into_iter().map(|l| l.word).collect();
                    words.join(",")
                });
                let extra = m.extra.map(|x| x.name);
                println!(
                    "  {} {efforts:?} default {:?} extra {extra:?}",
                    m.id, m.default_effort
                );
            }
        }
    }
}
