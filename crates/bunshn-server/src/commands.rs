//! Composer completions (`Request::ListCommands`): each harness's slash commands, skills and
//! agents, asked of the harness itself in the project folder and cached for a while. Claude
//! `initialize`, Codex `skills/list`, a short-lived `opencode serve`, `grok inspect --json`,
//! and Antigravity's `available_commands_update`.
//! Claude's `initialize` also gives its models and agents (`ListModels`, `ListAgents`).

use std::{
    collections::HashMap,
    ffi::OsString,
    path::Path,
    process::Stdio,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bunshn_protocol::{AgentInfo, CommandInfo, CommandKind, ModelInfo, Provider};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const KEEP: Duration = Duration::from_secs(300);

type Key = (&'static str, String);
type Cache = HashMap<Key, (Instant, Listing)>;

/// What a harness lists in a folder: completions, and (Claude only) its models and agents.
#[derive(Clone, Default)]
pub struct Listing {
    pub commands: Vec<CommandInfo>,
    pub models: Vec<ModelInfo>,
    pub agents: Vec<AgentInfo>,
}

impl From<Vec<CommandInfo>> for Listing {
    fn from(commands: Vec<CommandInfo>) -> Self {
        Self {
            commands,
            ..Self::default()
        }
    }
}

/// What Bunshn itself does with a prompt that is just this.
pub fn add_own(p: Provider, list: &mut Vec<CommandInfo>) {
    // Bunshn's, not the harness's.
    list.retain(|c| c.text != CLEAR);
    let own = [
        ("compact", "Sum up the conversation to make room"),
        ("clear", "Start again with an empty context"),
        ("mcp", "Start the agent's MCP servers again"),
    ];
    for (name, about) in own {
        let text = format!("/{name}");
        // Grok cannot compact from here.
        if (p == Provider::Grok && name == "compact") || list.iter().any(|c| c.text == text) {
            continue;
        }
        list.push(CommandInfo {
            name: name.to_owned(),
            description: Some(about.to_owned()),
            kind: CommandKind::Command,
            text,
        });
    }
}

#[derive(Default)]
pub struct Commands(
    Mutex<Cache>,
    Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
);

impl Commands {
    /// The last list, and whether it is due a refresh (older than `KEEP`). A stale entry is
    /// marked fresh here so only one caller refreshes it.
    pub fn cached(&self, p: Provider, dir: &str) -> Option<(Listing, bool)> {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (at, c) = map.get_mut(&(crate::defaults::key(p), dir.to_owned()))?;
        let stale = at.elapsed() >= KEEP;
        if stale {
            *at = Instant::now();
        }
        Some((c.clone(), stale))
    }

    pub fn store(&self, p: Provider, dir: &str, c: Listing) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(
            (crate::defaults::key(p), dir.to_owned()),
            (Instant::now(), c),
        );
    }

    /// One lock per harness and folder, held while probing, so requests that miss the cache
    /// together start one harness, not one each.
    pub fn gate(&self, p: Provider, dir: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.1.lock().unwrap_or_else(|e| e.into_inner());
        map.entry((crate::defaults::key(p), dir.to_owned()))
            .or_default()
            .clone()
    }
}

/// The user's command to start again with an empty context. The server's own: no harness sees it.
const CLEAR: &str = "/clear";

pub fn is_clear(prompt: &str) -> bool {
    prompt.trim() == CLEAR
}

/// Ask the harness for its list in `dir`.
pub async fn probe(
    p: Provider,
    bin: &OsString,
    dir: &str,
    codex: &crate::codex::CodexAdapter,
) -> anyhow::Result<Listing> {
    Ok(match p {
        Provider::ClaudeCode => claude(bin, dir).await?,
        Provider::OpenCode => opencode(bin, dir).await?.into(),
        Provider::Codex => codex
            .list_skills(dir)
            .await?
            .into_iter()
            .map(|(c, _)| c)
            .collect::<Vec<_>>()
            .into(),
        Provider::Grok => grok(bin, dir).await?.into(),
        Provider::Antigravity => antigravity(bin, dir).await?.into(),
    })
}

fn item(kind: CommandKind, sigil: &str, name: &str, description: Option<&str>) -> CommandInfo {
    CommandInfo {
        name: name.to_owned(),
        description: description.filter(|d| !d.is_empty()).map(str::to_owned),
        kind,
        text: format!("{sigil}{name}"),
    }
}

/// `sigil`-prefixed words in `text` (at the start or after whitespace) as `(start, end, name)`,
/// offsets in chars; trailing sentence punctuation is not part of the name.
pub fn mentions(text: &str, sigil: char) -> Vec<(usize, usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == sigil && (i == 0 || chars[i - 1].is_whitespace()) {
            let mut end = i + 1;
            while end < chars.len() && !chars[end].is_whitespace() {
                end += 1;
            }
            while end > i + 1 && matches!(chars[end - 1], '.' | ',' | ';' | '!' | '?' | ')') {
                end -= 1;
            }
            if end > i + 1 {
                out.push((i, end, chars[i + 1..end].iter().collect()));
            }
            i = end;
        } else {
            i += 1;
        }
    }
    out
}

/// Claude Code: `initialize`'s `commands` (slash commands and skills), `agents` and `models`.
pub async fn claude(bin: &OsString, dir: &str) -> anyhow::Result<Listing> {
    let mut cmd = crate::defaults::command(bin, Path::new(dir));
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
    ])
    .stdin(Stdio::piped());
    let mut child = cmd.spawn()?;
    let _tree = crate::job::contain(&child);
    let mut stdin = child.stdin.take().expect("piped");
    let req = json!({"type": "control_request", "request_id": "init",
        "request": {"subtype": "initialize"}});
    stdin.write_all(format!("{req}\n").as_bytes()).await?;
    let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
    let res = tokio::time::timeout(PROBE_TIMEOUT, async {
        while let Some(l) = lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            if v["type"] == "control_response" {
                return Ok(parse_claude(&v["response"]["response"]));
            }
        }
        anyhow::bail!("claude closed before answering")
    })
    .await;
    drop(stdin);
    let _ = child.kill().await;
    res?
}

fn parse_claude(init: &Value) -> Listing {
    let list = |k: &str| init[k].as_array().cloned().unwrap_or_default();
    // "default" is the desktop's own first row (no `--model`).
    let models = list("models")
        .into_iter()
        .filter(|m| m["value"] != "default")
        .filter_map(|m| {
            let id = m["value"].as_str()?.to_owned();
            let name = m["displayName"]
                .as_str()
                .map_or_else(|| id.clone(), str::to_owned);
            Some(ModelInfo { id, name })
        })
        .collect();
    // Each can run the whole session (`--agent`), so none is a subagent here.
    let agents = list("agents")
        .into_iter()
        .filter_map(|a| {
            let name = a["name"].as_str()?.to_owned();
            Some(AgentInfo {
                id: name.clone(),
                name,
                description: a["description"].as_str().map(str::to_owned),
                subagent: false,
            })
        })
        .collect();
    let commands = list("commands").into_iter().filter_map(|c| {
        let desc = c["description"].as_str().map(|d| {
            d.strip_suffix(c["descriptionEnding"].as_str().unwrap_or("\0"))
                .unwrap_or(d)
        });
        Some(item(CommandKind::Command, "/", c["name"].as_str()?, desc))
    });
    let mentions = list("agents").into_iter().filter_map(|a| {
        let name = a["name"].as_str()?;
        Some(item(
            CommandKind::Agent,
            "@agent-",
            name,
            a["description"].as_str(),
        ))
    });
    Listing {
        commands: commands.chain(mentions).collect(),
        models,
        agents,
    }
}

/// Codex `skills/list` for one folder: enabled skills, mentioned as `$name`.
pub fn parse_codex(res: &Value) -> Vec<(CommandInfo, String)> {
    res["data"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|d| d["skills"].as_array().cloned().unwrap_or_default())
        .filter(|s| s["enabled"].as_bool().unwrap_or(true))
        .filter_map(|s| {
            let i = item(
                CommandKind::Skill,
                "$",
                s["name"].as_str()?,
                s["interface"]["shortDescription"]
                    .as_str()
                    .or(s["description"].as_str()),
            );
            Some((i, s["path"].as_str()?.to_owned()))
        })
        .collect()
}

/// OpenCode: a short-lived `opencode serve` in the folder; `/api/command` as `/name`,
/// `/api/skill` as `$id`, subagents from `/api/agent` as `@name` (plugins load first).
pub async fn opencode(bin: &OsString, dir: &str) -> anyhow::Result<Vec<CommandInfo>> {
    let dir_h = crate::http::encode(dir);
    crate::defaults::with_opencode(bin, Path::new(dir), async |ep| {
        let get = async |path: &str| {
            ep.request("GET", path, None, &[("x-opencode-directory", &dir_h)])
                .await
        };
        for _ in 0..100 {
            match get("/api/plugin").await {
                Ok(v) if crate::opencode_http::plugins_settled(&v) => break,
                Ok(_) => tokio::time::sleep(Duration::from_millis(150)).await,
                Err(_) => break,
            }
        }
        Ok(parse_opencode(
            &get("/api/command").await?,
            &get("/api/skill").await?,
            &get("/api/agent").await?,
        ))
    })
    .await
}

pub fn parse_opencode(commands: &Value, skills: &Value, agents: &Value) -> Vec<CommandInfo> {
    let data = |v: &Value| v["data"].as_array().cloned().unwrap_or_default();
    let c = data(commands).into_iter().filter_map(|c| {
        Some(item(
            CommandKind::Command,
            "/",
            c["name"].as_str()?,
            c["description"].as_str(),
        ))
    });
    let s = data(skills).into_iter().filter_map(|s| {
        Some(item(
            CommandKind::Skill,
            "$",
            s["id"].as_str().or(s["name"].as_str())?,
            s["description"].as_str(),
        ))
    });
    let a = crate::opencode_http::parse_agents(agents)
        .into_iter()
        .filter(|a| a.subagent)
        .map(|a| item(CommandKind::Agent, "@", &a.id, a.description.as_deref()));
    c.chain(s).chain(a).collect()
}

/// Grok Build: `grok inspect --json` skills, run as `/name`.
pub async fn grok(bin: &OsString, dir: &str) -> anyhow::Result<Vec<CommandInfo>> {
    let mut cmd = crate::defaults::command(bin, Path::new(dir));
    cmd.args(["inspect", "--json"]);
    let out = tokio::time::timeout(PROBE_TIMEOUT, crate::job::output(cmd)).await??;
    let v: Value = serde_json::from_slice(&out.stdout)?;
    Ok(v["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some(item(
                CommandKind::Command,
                "/",
                s["name"].as_str()?,
                s["description"].as_str(),
            ))
        })
        .collect())
}

/// Antigravity: a short-lived `agy acp --stdio` session emits `available_commands_update` right
/// after `session/new`, listing slash commands and discovered workspace/global skills.
pub async fn antigravity(bin: &OsString, dir: &str) -> anyhow::Result<Vec<CommandInfo>> {
    let mut cmd = crate::defaults::command(bin, Path::new(dir));
    cmd.args(["acp", "--stdio"]).stdin(Stdio::piped());
    let mut child = cmd.spawn()?;
    let _tree = crate::job::contain(&child);
    let mut stdin = child.stdin.take().expect("piped");
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {},
            "clientInfo": {"name": "bunshn", "version": env!("CARGO_PKG_VERSION")},
        },
    });
    let new = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "session/new",
        "params": {"cwd": dir, "mcpServers": []},
    });
    stdin
        .write_all(format!("{init}\n{new}\n").as_bytes())
        .await?;
    let mut lines = BufReader::new(child.stdout.take().expect("piped")).lines();
    let res = tokio::time::timeout(PROBE_TIMEOUT, async {
        while let Some(l) = lines.next_line().await? {
            let Ok(v) = serde_json::from_str::<Value>(&l) else {
                continue;
            };
            if v["id"] == 2 && v["error"].is_object() {
                let msg = v["error"]["message"]
                    .as_str()
                    .unwrap_or("session/new failed");
                anyhow::bail!("antigravity: {msg}");
            }
            if v["method"] == "session/update"
                && v["params"]["update"]["sessionUpdate"] == "available_commands_update"
            {
                return Ok(parse_antigravity(&v["params"]["update"]));
            }
        }
        anyhow::bail!("antigravity closed before listing commands")
    })
    .await;
    drop(stdin);
    let _ = child.kill().await;
    res?
}

fn parse_antigravity(update: &Value) -> Vec<CommandInfo> {
    update["availableCommands"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            Some(item(
                CommandKind::Command,
                "/",
                c["name"].as_str()?,
                c["description"].as_str(),
            ))
        })
        .collect()
}

#[cfg(test)]
mod real {
    /// `cargo test -p bunshn-server --lib -- --ignored real_commands --nocapture`
    #[tokio::test]
    #[ignore]
    async fn real_commands() {
        let dir = env!("CARGO_MANIFEST_DIR");
        let show = |name: &str, r: anyhow::Result<Vec<bunshn_protocol::CommandInfo>>| match r {
            Ok(l) => println!(
                "{name}: {} {:?}",
                l.len(),
                l.iter().take(5).map(|c| &c.text).collect::<Vec<_>>()
            ),
            Err(e) => println!("{name}: {e:#}"),
        };
        show(
            "claude",
            super::claude(&"claude".into(), dir)
                .await
                .map(|l| l.commands),
        );
        show("grok", super::grok(&"grok".into(), dir).await);
        show("opencode", super::opencode(&"opencode".into(), dir).await);
        show("antigravity", super::antigravity(&"agy".into(), dir).await);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lists_clear_once() {
        let own = item(CommandKind::Command, "/", "clear", Some("The harness's"));
        for mut list in [vec![own], Vec::new()] {
            add_own(Provider::ClaudeCode, &mut list);
            let clear: Vec<_> = list.iter().filter(|c| c.text == CLEAR).collect();
            assert_eq!(clear.len(), 1);
            let about = clear[0].description.as_deref();
            assert_eq!(about, Some("Start again with an empty context"));
        }
    }

    #[test]
    fn finds_mentions() {
        assert_eq!(
            mentions("@a hi x@b @c. $d", '@'),
            vec![(0, 2, "a".into()), (10, 12, "c".into())]
        );
        assert_eq!(
            mentions("use $doc:x, ok", '$'),
            vec![(4, 10, "doc:x".into())]
        );
        assert!(mentions("@ alone", '@').is_empty());
    }

    #[test]
    fn parses_claude_init() {
        let init = json!({
            "commands": [{"name": "review", "description": "Review (user)", "descriptionEnding": " (user)"}],
            "agents": [{"name": "explore", "description": "Find code"}],
            "models": [
                {"value": "default", "displayName": "Default (recommended)"},
                {"value": "opus", "displayName": "Opus 5.5"},
            ],
        });
        let l = parse_claude(&init);
        assert_eq!((l.models.len(), l.models[0].id.as_str()), (1, "opus"));
        assert_eq!(l.models[0].name, "Opus 5.5");
        assert_eq!(
            (l.agents[0].id.as_str(), l.agents[0].subagent),
            ("explore", false)
        );
        let c = l.commands;
        assert_eq!(c[0].text, "/review");
        assert_eq!(c[0].description.as_deref(), Some("Review"));
        assert_eq!(
            (c[1].text.as_str(), c[1].kind),
            ("@agent-explore", CommandKind::Agent)
        );
    }

    #[test]
    fn parses_codex_and_opencode() {
        let res = json!({"data": [{"skills": [
            {"name": "pdf", "description": "PDFs", "path": "/s/pdf/SKILL.md", "enabled": true},
            {"name": "off", "path": "/x", "enabled": false},
        ]}]});
        let c = parse_codex(&res);
        assert_eq!(c.len(), 1);
        assert_eq!(
            (c[0].0.text.as_str(), c[0].1.as_str()),
            ("$pdf", "/s/pdf/SKILL.md")
        );
        let o = parse_opencode(
            &json!({"data": [{"name": "init", "description": "Make AGENTS.md"}]}),
            &json!({"data": [{"id": "opencode", "name": "OpenCode"}]}),
            &json!({"data": [{"id": "build", "mode": "primary"}, {"id": "oracle", "mode": "subagent"}]}),
        );
        let texts: Vec<_> = o.iter().map(|c| c.text.as_str()).collect();
        assert_eq!(texts, ["/init", "$opencode", "@oracle"]);
        let a = parse_antigravity(&json!({
            "availableCommands": [
                {"name": "plan", "description": "Plan before coding"},
                {"name": "compact", "description": "Summarize history"},
            ]
        }));
        assert_eq!(
            (a.len(), a[0].text.as_str(), a[0].description.as_deref()),
            (2, "/plan", Some("Plan before coding"))
        );
    }
}
