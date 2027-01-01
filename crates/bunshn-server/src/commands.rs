//! Composer completions (`Request::ListCommands`): each harness's slash commands, skills and
//! agents, asked of the harness itself in the project folder and cached for a while. Claude
//! `initialize`, Codex `skills/list`, a short-lived `opencode serve`, `grok inspect --json`,
//! and Antigravity's `available_commands_update`. The same answers feed `skills.rs`.
//! Claude's `initialize` also gives its models and agents (`ListModels`, `ListAgents`).

use crate::limited::Lines;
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
use tokio::io::{AsyncWriteExt, BufReader};

use crate::near::{self, Near as _};
use crate::skills::{self, Origin, Skill};

const PROBE_TIMEOUT: Duration = Duration::from_secs(30);
const KEEP: Duration = Duration::from_secs(300);
/// A list this old is of a folder nobody uses, such as a removed worktree.
const FORGET: Duration = Duration::from_secs(24 * 3600);

type Key = (&'static str, String);
type Cache = HashMap<Key, (Instant, Listing)>;

/// What a harness lists in a folder: completions, skills, and (Claude only) its models and agents.
#[derive(Clone, Default)]
pub struct Listing {
    pub commands: Vec<CommandInfo>,
    pub models: Vec<ModelInfo>,
    pub agents: Vec<AgentInfo>,
    pub skills: Vec<Skill>,
    /// Asked without the project's own skills, which wait for the user's trust.
    pub closed: bool,
    /// Why there are no `skills`, if it did not give them.
    pub failed: Option<String>,
}

impl Listing {
    fn new(commands: Vec<CommandInfo>, skills: Option<Vec<Skill>>) -> Self {
        Self {
            commands,
            failed: skills.is_none().then(|| "it gave no list of skills".into()),
            skills: skills.unwrap_or_default(),
            ..Self::default()
        }
    }
}

/// Why a harness did not answer, in words for an agent.
pub fn why(e: &anyhow::Error) -> String {
    let io = e.chain().find_map(|c| c.downcast_ref::<std::io::Error>());
    if io.is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) {
        bunshn_protocol::NOT_INSTALLED.into()
    } else if e.chain().any(|c| c.is::<tokio::time::error::Elapsed>()) {
        "it took too long".into()
    } else {
        format!("{e:#}")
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

/// `$name` for the message box, where the harness's own list has none.
pub fn add_dollar(p: Provider, skills: &[Skill], list: &mut Vec<CommandInfo>) {
    let named = skills.iter().filter(|s| skills::by_dollar(p, s));
    let named = named.map(|s| item(CommandKind::Skill, "$", &s.name, s.about.as_deref()));
    list.extend(named);
}

#[derive(Default)]
pub struct Commands(
    Mutex<Cache>,
    Mutex<HashMap<Key, Arc<tokio::sync::Mutex<()>>>>,
    /// Changes when what Claude may list does. See [`Commands::withdrawn`].
    tokio::sync::watch::Sender<()>,
);

impl Commands {
    /// The last list, and whether it is due a refresh (older than `KEEP`). It stays so until the
    /// harness has answered; `gate` keeps it to one refresh at a time.
    pub fn cached(&self, p: Provider, dir: &str) -> Option<(Listing, bool)> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (at, c) = map.get(&(crate::defaults::key(p), dir.to_owned()))?;
        Some((c.clone(), at.elapsed() >= KEEP))
    }

    pub fn store(&self, p: Provider, dir: &str, c: Listing) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, (at, _)| at.elapsed() < FORGET);
        map.insert(
            (crate::defaults::key(p), dir.to_owned()),
            (Instant::now(), c),
        );
    }

    /// It did not answer: what it listed before stays for the message box, but not the skills.
    pub fn store_failed(&self, p: Provider, dir: &str, why: String) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, (at, _)| at.elapsed() < FORGET);
        let entry = map.entry((crate::defaults::key(p), dir.to_owned()));
        let (at, list) = entry.or_insert_with(|| (Instant::now(), Listing::default()));
        *at = Instant::now();
        list.skills.clear();
        list.closed = false;
        list.failed = Some(why);
    }

    /// Taken before one looks what `p` may list; [`Self::store_new`] and [`Withdrawn::unless`] then
    /// know if that changed since.
    pub fn withdrawn(&self, p: Provider) -> Withdrawn {
        Withdrawn((p != Provider::Grok).then(|| self.2.subscribe()))
    }

    /// Keep what `p` answered, or that it did not, unless what it may list has changed since
    /// `since`.
    pub fn store_new(
        &self,
        p: Provider,
        dir: &str,
        res: &anyhow::Result<Listing>,
        since: &Withdrawn,
    ) {
        match res {
            // A change from here on finds it in the list.
            Ok(c) => self.store(p, dir, c.clone()),
            Err(e) => self.store_failed(p, dir, why(e)),
        }
        if since
            .0
            .as_ref()
            .is_some_and(|s| matches!(s.has_changed(), Ok(true)))
        {
            self.forget_lists(p);
        }
    }

    /// The user asks what is there now.
    pub fn forget_dir(&self, dir: &str) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|(_, of), _| of != dir);
    }

    /// What `p` may list has changed: also a list that is on its way does not count.
    pub fn forget(&self, p: Provider) {
        if p == Provider::ClaudeCode {
            self.2.send_replace(());
        }
        self.forget_lists(p);
    }

    /// The user's word on a project's settings has changed, for every harness that has them.
    pub fn forget_projects(&self) {
        self.forget(Provider::ClaudeCode);
        for p in [Provider::OpenCode, Provider::Codex, Provider::Antigravity] {
            self.forget_lists(p);
        }
    }

    fn forget_lists(&self, p: Provider) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|(of, _), _| *of != crate::defaults::key(p));
    }

    /// One lock per harness and folder, held while probing, so requests that miss the cache
    /// together start one harness, not one each.
    pub fn gate(&self, p: Provider, dir: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut map = self.1.lock().unwrap_or_else(|e| e.into_inner());
        // Those that nobody holds or waits for.
        map.retain(|_, gate| Arc::strong_count(gate) > 1);
        map.entry((crate::defaults::key(p), dir.to_owned()))
            .or_default()
            .clone()
    }
}

/// See [`Commands::withdrawn`].
pub struct Withdrawn(Option<tokio::sync::watch::Receiver<()>>);

impl Withdrawn {
    /// What `probe` gives, or nothing as soon as what may be listed changes: the process that was
    /// asked then ends.
    pub async fn unless<T>(&mut self, probe: impl Future<Output = T>) -> Option<T> {
        let Some(changed) = &mut self.0 else {
            return Some(probe.await);
        };
        tokio::select! {
            biased;
            _ = changed.changed() => None,
            res = probe => Some(res),
        }
    }
}

/// The user's command to start again with an empty context. The server's own: no harness sees it.
const CLEAR: &str = "/clear";

pub fn is_clear(prompt: &str) -> bool {
    prompt.trim() == CLEAR
}

/// Ask the harness for its list in `dir`. `open`: the user trusts what is there, and `held`: it
/// thereby leaves something out (`project_trust.rs`).
pub async fn probe(
    p: Provider,
    bin: &OsString,
    dir: &str,
    (open, held): (bool, bool),
    codex: &crate::codex::CodexAdapter,
) -> anyhow::Result<Listing> {
    match p {
        Provider::ClaudeCode => {
            let mut list = claude(bin, dir, open).await?;
            let set = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty());
            let home = set.map_or_else(|| crate::shared::home().join(".claude"), Into::into);
            claude_paths(&mut list.skills, Path::new(dir), &home);
            list.closed = held;
            Ok(list)
        }
        Provider::OpenCode => {
            let mut list = opencode(bin, dir, open).await?;
            list.closed = held;
            Ok(list)
        }
        Provider::Codex => {
            let list = codex.skills(dir).await?;
            let commands = parse_codex(&list).into_iter().map(|(c, _)| c).collect();
            Ok(Listing::new(commands, skills::codex(&list)))
        }
        Provider::Grok => grok(bin, dir).await,
        // It would run what is there, and has no way not to.
        // Not asked at all, so it says nothing, also not "no".
        Provider::Antigravity if !open => Ok(Listing {
            closed: true,
            failed: Some("it needs your trust in this project first".into()),
            ..Listing::default()
        }),
        Provider::Antigravity => antigravity(bin, dir).await,
    }
}

/// Claude does not say where a skill is: the folder of that name in the project, in a folder above
/// it, or in `home`, Claude's own folder.
fn claude_paths(skills: &mut [Skill], dir: &Path, home: &Path) {
    let synced = std::fs::read_dir(home.join("skills/synced"));
    let synced: Vec<_> = synced.into_iter().flatten().flatten().collect();
    for s in skills {
        let name = s.name.rsplit(':').next().unwrap_or_default();
        if name.contains(['/', '\\']) || name.starts_with('.') {
            continue;
        }
        let mut folders = match s.origin {
            Some(Origin::Project) => dir.ancestors().map(|d| d.join(".claude/skills")).collect(),
            Some(Origin::You) => vec![home.join("skills")],
            Some(Origin::Synced) => synced.iter().map(|d| d.path()).collect(),
            _ => Vec::new(),
        }
        .into_iter()
        .map(|d| d.join(name).join("SKILL.md"));
        // A link that leads away is not followed: a share there would learn who the user is.
        let path =
            folders.find(|p| near::opened([dir.to_owned(), home.to_owned()], || p.is_a_file()));
        s.path = path.map(|p| p.to_string_lossy().into_owned());
    }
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
/// Without hooks and MCP servers: nobody has asked for those to run. Unless `open` without anything
/// of the project.
pub async fn claude(bin: &OsString, dir: &str, open: bool) -> anyhow::Result<Listing> {
    let mut cmd = crate::defaults::command(bin, Path::new(dir));
    cmd.args([
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--strict-mcp-config",
        "--settings",
        r#"{"disableAllHooks":true}"#,
    ])
    .stdin(Stdio::piped());
    if !open {
        cmd.args(crate::project_trust::CLOSED);
    }
    let mut child = cmd.spawn()?;
    let _tree = crate::job::contain(&child);
    let mut stdin = child.stdin.take().expect("piped");
    let req = json!({"type": "control_request", "request_id": "init",
        "request": {"subtype": "initialize"}});
    stdin.write_all(format!("{req}\n").as_bytes()).await?;
    let mut lines = Lines::new(BufReader::new(child.stdout.take().expect("piped")));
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
        let about = skills::claude_about(&c);
        Some(item(CommandKind::Command, "/", c["name"].as_str()?, about))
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
        models,
        agents,
        ..Listing::new(commands.chain(mentions).collect(), skills::claude(init))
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
/// Unless `open` without anything of the project.
pub async fn opencode(bin: &OsString, dir: &str, open: bool) -> anyhow::Result<Listing> {
    let dir_h = crate::http::encode(dir);
    crate::defaults::with_opencode(bin, Path::new(dir), open, async |ep| {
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
        let skills = get("/api/skill").await?;
        let commands = parse_opencode(
            &get("/api/command").await?,
            &skills,
            &get("/api/agent").await?,
        );
        let skills = skills::opencode(&skills, dir, &crate::shared::home());
        Ok(Listing::new(commands, skills))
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
pub async fn grok(bin: &OsString, dir: &str) -> anyhow::Result<Listing> {
    let mut cmd = crate::defaults::command(bin, Path::new(dir));
    cmd.args(["inspect", "--json"]);
    let out = tokio::time::timeout(PROBE_TIMEOUT, crate::job::output(cmd)).await??;
    let v = grok_json(&out.stdout)?;
    let commands = v["skills"]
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
        .collect();
    let skills = skills::grok(&v, dir, &crate::shared::home());
    Ok(Listing::new(commands, skills))
}

/// What `grok inspect --json` printed.
fn grok_json(out: &[u8]) -> anyhow::Result<Value> {
    let read = serde_json::from_slice(out);
    read.map_err(|_| anyhow::anyhow!("it gave no answer that Bunshn can read"))
}

/// Antigravity: a short-lived `agy acp --stdio` session emits `available_commands_update` right
/// after `session/new`, listing slash commands and discovered workspace/global skills.
pub async fn antigravity(bin: &OsString, dir: &str) -> anyhow::Result<Listing> {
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
    let mut lines = Lines::new(BufReader::new(child.stdout.take().expect("piped")));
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
                let update = &v["params"]["update"];
                return Ok(Listing::new(
                    parse_antigravity(update),
                    skills::antigravity(update),
                ));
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
        let show = |name: &str, r: anyhow::Result<super::Listing>| match r {
            Ok(l) => println!(
                "{name}: {} {:?}",
                l.commands.len(),
                l.commands
                    .iter()
                    .take(5)
                    .map(|c| &c.text)
                    .collect::<Vec<_>>()
            ),
            Err(e) => println!("{name}: {e:#}"),
        };
        show("claude", super::claude(&"claude".into(), dir, false).await);
        show("grok", super::grok(&"grok".into(), dir).await);
        show(
            "opencode",
            super::opencode(&"opencode".into(), dir, false).await,
        );
        show("antigravity", super::antigravity(&"agy".into(), dir).await);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_of_grok_that_cannot_be_read_says_so_in_plain_words() {
        for out in [&b""[..], b"Error: no"] {
            let why = why(&grok_json(out).unwrap_err());
            assert_eq!(why, "it gave no answer that Bunshn can read");
        }
    }

    /// Looking at a share signs the user in there, so a link that leads away is not followed. The
    /// device path stands for one: it leads back here, so that a look would find the file.
    /// `near.rs` tests the shares themselves.
    #[cfg(windows)]
    #[test]
    fn a_skills_folder_that_leads_away_is_not_looked_into() {
        let root = crate::temp::temp_dir("claude-away");
        let (home, tree) = (root.join("home"), root.join("tree"));
        std::fs::create_dir_all(root.join("far/own")).unwrap();
        std::fs::write(root.join("far/own/SKILL.md"), "x").unwrap();
        std::fs::create_dir_all(tree.join(".claude")).unwrap();
        // The long way round to a local folder: by its words it is not on a drive.
        let far = format!(r"\\?\GLOBALROOT\??\{}", root.join("far").display());
        std::os::windows::fs::symlink_dir(far, tree.join(".claude/skills")).unwrap();
        assert!(tree.join(".claude/skills/own/SKILL.md").is_file());
        let init = json!({"commands": [{"name": "own", "source": "project"}]});
        let mut skills = parse_claude(&init).skills;
        claude_paths(&mut skills, &tree, &home);
        assert_eq!(skills[0].path, None);
    }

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

    fn age(kept: &Commands, dir: &str, by: Duration) {
        let mut map = kept.0.lock().unwrap();
        let (at, _) = map.get_mut(&("grok", dir.to_owned())).unwrap();
        *at = at.checked_sub(by).unwrap();
    }

    #[test]
    fn an_old_list_stays_old_until_a_new_one_is_there() {
        let (kept, p) = (Commands::default(), Provider::Grok);
        kept.store(p, "d", Listing::default());
        assert!(!kept.cached(p, "d").unwrap().1);
        age(&kept, "d", KEEP);
        // Asked twice: the first may still be waiting for the harness, or was cancelled.
        assert!(kept.cached(p, "d").unwrap().1);
        assert!(kept.cached(p, "d").unwrap().1);
        kept.store(p, "d", Listing::default());
        assert!(!kept.cached(p, "d").unwrap().1);
    }

    #[test]
    fn a_list_from_before_a_change_is_not_kept() {
        let (kept, p) = (Commands::default(), Provider::ClaudeCode);
        let since = kept.withdrawn(p);
        kept.store_new(p, "d", &Ok(Listing::default()), &since);
        assert!(kept.cached(p, "d").is_some());
        kept.forget(Provider::Grok);
        assert!(kept.cached(p, "d").is_some());
        kept.forget(p);
        kept.store_new(p, "d", &Ok(Listing::default()), &since);
        kept.store_new(p, "d", &Err(anyhow::anyhow!("x")), &since);
        assert!(kept.cached(p, "d").is_none());
    }

    #[test]
    fn folders_nobody_asks_about_are_forgotten() {
        let (kept, p) = (Commands::default(), Provider::Grok);
        for dir in ["gone", "used"] {
            kept.store(p, dir, Listing::default());
        }
        age(&kept, "gone", FORGET);
        age(&kept, "used", KEEP);
        kept.store(p, "new", Listing::default());
        assert!(kept.cached(p, "gone").is_none() && kept.cached(p, "used").is_some());
        let held = kept.gate(p, "held");
        drop(kept.gate(p, "free"));
        assert!(Arc::ptr_eq(&held, &kept.gate(p, "held")));
        assert_eq!(kept.1.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_failure_is_not_an_empty_list_of_skills() {
        let (kept, p) = (Commands::default(), Provider::Grok);
        let one = item(CommandKind::Command, "/", "pdf", None);
        kept.store(p, "d", Listing::new(vec![one], Some(Vec::new())));
        let gone = anyhow::Error::from(std::io::Error::from(std::io::ErrorKind::NotFound));
        kept.store_failed(p, "d", why(&gone.context("starting it")));
        let (list, stale) = kept.cached(p, "d").unwrap();
        assert_eq!((list.commands.len(), stale), (1, false));
        assert_eq!(list.failed.as_deref(), Some("not installed"));
        assert!(Listing::new(Vec::new(), None).failed.is_some());
    }

    #[test]
    fn finds_the_folders_of_claudes_skills() {
        let root = crate::temp::temp_dir("claude-paths");
        let (home, tree) = (root.join("home"), root.join("tree"));
        let made = [
            tree.join(".claude/skills/own"),
            home.join("skills/mine"),
            home.join("skills/synced/a1/docs"),
        ];
        for d in &made {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("SKILL.md"), "x").unwrap();
        }
        let init = json!({"commands": [
            {"name": "own", "source": "project"},
            {"name": "mine", "source": "user"},
            {"name": "anthropic-skills:docs", "source": "synced"},
            {"name": "mine"},
            {"name": "../skills/mine", "source": "user"},
        ]});
        let mut skills = parse_claude(&init).skills;
        claude_paths(&mut skills, &tree.join("below"), &home);
        let found: Vec<_> = skills.iter().map(|s| s.path.clone()).collect();
        let at = |d: &std::path::PathBuf| Some(d.join("SKILL.md"));
        let found: Vec<_> = found.into_iter().map(|p| p.map(Into::into)).collect();
        assert_eq!(
            found,
            [at(&made[0]), at(&made[1]), at(&made[2]), None, None]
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
