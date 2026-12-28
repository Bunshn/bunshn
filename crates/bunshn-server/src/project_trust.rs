//! Whether Claude may load a project's own settings. With `-p` it never asks if a folder is to be
//! trusted: hooks, tool servers, `env` and `apiKeyHelper` in it take effect at once, in every
//! permission mode. So it starts [`CLOSED`] unless the user has said yes to exactly what is there
//! now. The lock is where Claude is started (`claude.rs`, `commands.rs`); the question is asked in
//! `Core::run_turn`, on the card of `skill_ask.rs`.
//!
//! In doubt it stays closed: what cannot be read or understood is asked about, and only for once.

use std::{fs, io, path::Path};

use bunshn_client::words::PROJECT_ASK;
use bunshn_protocol::{ProjectId, ProtoError, Provider, Thread, ThreadId, TurnId};
use rusqlite::params;
use serde_json::{Value, json};

use crate::{
    Core,
    acp_adapter::APPROVAL_JSON_MAX,
    skill_ask::{Asked, CARD_REST},
    skill_check::{Places, gone, hash_of, main_checkout, read_file, roots, shown},
    store::{Store, ThreadCtx, internal, lock, now_ms},
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS project_trust(
    project_id TEXT NOT NULL, hash TEXT NOT NULL, at INTEGER NOT NULL,
    PRIMARY KEY(project_id, hash));
";

/// Claude with the user's own settings alone: no settings files, `.mcp.json`, skills, commands or
/// agents of the project. Its `CLAUDE.md` goes too; [`WITH_CLAUDE_MD`] brings that back.
pub const CLOSED: [&str; 2] = ["--setting-sources", "user"];

/// With it Claude reads `CLAUDE.md` and `.claude/rules` in the folders of `--add-dir`, and nothing
/// there that runs.
pub const WITH_CLAUDE_MD: &str = "CLAUDE_CODE_ADDITIONAL_DIRECTORIES_CLAUDE_MD";

/// The most bytes read of one file. A longer one can only be loaded once.
const FILE_MAX: u64 = 256 * 1024;
/// The most characters shown of one setting beside the whole file.
const LINE_MAX: usize = 500;

/// What a project would have Claude load.
#[derive(Debug, Clone)]
pub struct Found {
    files: Vec<File>,
    /// Names exactly this content: the SHA-256 of all that a yes covers.
    pub id: String,
    /// All of it was read and understood, so a yes can be for good.
    lasts: bool,
}

#[derive(Debug, Clone)]
struct File {
    name: String,
    text: String,
    /// What Claude would do for it, in words.
    does: Vec<String>,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Settings,
    /// `settings.local.json`. Claude adds to its permissions with each "allow" in a terminal, so a
    /// yes does not cover those.
    Local,
    Mcp,
}

/// What Claude would load in `places`. `None`: nothing, so there is nothing to ask.
pub fn read(places: &Places) -> Option<Found> {
    let mut reading = Reading::default();
    let claude = places.cwd.join(".claude");
    let same = |a: &Path, b: &Path| {
        a.canonicalize()
            .is_ok_and(|a| b.canonicalize().ok() == Some(a))
    };
    // In the user's home it is the user's own, which always loads.
    if !places.own.iter().any(|own| same(own, &claude)) {
        reading.file(&claude.join("settings.json"), "", Kind::Settings);
    }
    reading.file(&claude.join("settings.local.json"), "", Kind::Local);
    let real = places.cwd.canonicalize().ok();
    // Elsewhere a worktree has that of its main checkout too.
    if cfg!(not(windows)) {
        for dir in places.cwd.ancestors() {
            let Some(main) = main_checkout(dir) else {
                continue;
            };
            let below = places.cwd.strip_prefix(dir).unwrap_or(Path::new(""));
            for at in [main.clone(), main.join(below)] {
                let file = at.join(".claude/settings.local.json");
                reading.file(&file, "main checkout: ", Kind::Local);
            }
        }
    }
    let mut seen = Vec::new();
    for cwd in [Some(places.cwd.clone()), real].into_iter().flatten() {
        for dir in cwd.ancestors() {
            let id = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
            if !seen.contains(&id) {
                let above = if seen.is_empty() {
                    ""
                } else {
                    "folder above: "
                };
                seen.push(id);
                reading.file(&dir.join(".mcp.json"), above, Kind::Mcp);
            }
        }
    }
    let more = || {
        let kinds = ["skills", "commands", "agents"];
        let all = roots("", places).into_iter();
        all.flat_map(|r| kinds.map(|k| r.join(".claude").join(k)))
            .any(|dir| match fs::read_dir(dir) {
                Ok(mut list) => list.next().is_some(),
                Err(e) => !gone(&e),
            })
    };
    if reading.files.is_empty() && !more() {
        return None;
    }
    Some(Found {
        id: hash_of(b"", &reading.covered),
        files: reading.files,
        lasts: !reading.unclear,
    })
}

#[derive(Default)]
struct Reading {
    files: Vec<File>,
    /// What the yes is for: each file's place and content.
    covered: Vec<(String, Vec<u8>)>,
    unclear: bool,
}

impl Reading {
    fn file(&mut self, path: &Path, place: &str, kind: Kind) {
        let meta = match fs::symlink_metadata(path) {
            Err(e) if gone(&e) => return,
            meta => meta,
        };
        let last = path.file_name().unwrap_or_default().to_string_lossy();
        let role = format!("{place}{last}");
        let mut unclear = Vec::new();
        let folder = path.parent().filter(|_| kind != Kind::Mcp);
        let folder = folder.and_then(|dir| fs::symlink_metadata(dir).ok());
        if [meta.as_ref().ok(), folder.as_ref()]
            .into_iter()
            .flatten()
            .any(|m| m.file_type().is_symlink())
        {
            unclear.push("It is a link to a file elsewhere".to_owned());
        }
        let bytes = read_file(path, FILE_MAX + 1).unwrap_or_else(|e: io::Error| {
            unclear.push(format!("It cannot be read: {e}"));
            Vec::new()
        });
        if bytes.len() as u64 > FILE_MAX {
            // What is behind it is not in the hash; this is what shows that it changed.
            let meta = fs::metadata(path).ok();
            let meta = meta.map(|m| (m.len(), m.modified().ok()));
            unclear.push("It is too long to look through".to_owned());
            self.covered
                .push((format!("{role} long"), format!("{meta:?}").into_bytes()));
        }
        let text = String::from_utf8_lossy(&bytes).into_owned();
        let value = std::str::from_utf8(&bytes).ok();
        let value = value.and_then(|t| serde_json::from_str::<Value>(t).ok());
        let value = value.filter(Value::is_object);
        let does = match &value {
            _ if !unclear.is_empty() => Vec::new(),
            Some(v) if says_nothing(v, kind) => return,
            Some(v) if kind == Kind::Mcp => servers(v),
            Some(v) => settings(v),
            None => {
                unclear.push("Bunshn cannot tell what it does".to_owned());
                Vec::new()
            }
        };
        match value {
            Some(mut v) if kind == Kind::Local && unclear.is_empty() => {
                v.as_object_mut().expect("object").remove("permissions");
                // The first "allow" in a terminal makes the file.
                if v != json!({}) {
                    self.covered.push((role, v.to_string().into_bytes()));
                }
            }
            _ => self.covered.push((role, bytes)),
        }
        for why in &unclear {
            self.covered.push((why.clone(), Vec::new()));
        }
        self.unclear |= !unclear.is_empty();
        self.files.push(File {
            name: shown(path),
            text,
            does: unclear.into_iter().chain(does).collect(),
        });
    }
}

/// Whether Claude does the same without the file.
fn says_nothing(v: &Value, kind: Kind) -> bool {
    let mut left = v.as_object().into_iter().flatten().filter(|(k, v)| {
        let none = kind == Kind::Mcp && *k == "mcpServers" && **v == json!({});
        *k != "$schema" && !none
    });
    left.next().is_none()
}

/// A value on one line.
fn line(v: &Value) -> String {
    let text = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    let text = text.replace('\n', "\\n");
    match text.char_indices().nth(LINE_MAX) {
        Some((end, _)) => format!("{}… (all of it is in the file below)", &text[..end]),
        None => text,
    }
}

/// What the servers of a `.mcp.json` are.
fn servers(v: &Value) -> Vec<String> {
    let Some(list) = v["mcpServers"].as_object() else {
        return vec![line(v)];
    };
    let one = |(name, s): (&String, &Value)| {
        let what = match (s["command"].as_str(), s["url"].as_str()) {
            (Some(command), _) => {
                let args = s["args"].as_array().into_iter().flatten().map(line);
                let words: Vec<_> = [command.to_owned()].into_iter().chain(args).collect();
                line(&json!(words.join(" ")))
            }
            (_, Some(url)) => line(&json!(url)),
            _ => line(s),
        };
        format!("Starts the tool server {}: {what}", line(&json!(name)))
    };
    list.iter().map(one).collect()
}

/// What the settings make Claude do. One that Bunshn does not know is named too.
fn settings(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for (key, value) in v.as_object().into_iter().flatten() {
        match (key.as_str(), value) {
            ("$schema" | "model", _) => {}
            ("hooks", Value::Object(events)) => {
                for (event, groups) in events {
                    hooks(event, groups, &mut out);
                }
            }
            ("env", Value::Object(vars)) => {
                let set = |(k, v): (&String, &Value)| format!("Sets {k} to {}", line(v));
                out.extend(vars.iter().map(set));
            }
            ("permissions", Value::Object(rules)) => {
                // Those that forbid or ask let nothing through.
                let more = rules
                    .iter()
                    .filter(|(k, _)| !matches!(&***k, "deny" | "ask"));
                out.extend(more.map(|(k, v)| format!("Permissions, {k}: {}", line(v))));
            }
            _ => out.push(format!("{}: {}", line(&json!(key)), line(value))),
        }
    }
    out
}

fn hooks(event: &str, groups: &Value, out: &mut Vec<String>) {
    let when = match event {
        "SessionStart" => "When a thread starts",
        "UserPromptSubmit" => "With every prompt",
        "PreToolUse" => "Before a tool runs",
        "PostToolUse" => "After a tool ran",
        "Stop" => "After every reply",
        other => &format!("At {}", line(&json!(other))),
    };
    let Some(groups) = groups.as_array() else {
        return out.push(format!("{when}: {}", line(groups)));
    };
    for g in groups {
        let of = g["matcher"].as_str().filter(|m| !m.is_empty());
        let of = of.map_or(String::new(), |m| format!(" ({})", line(&json!(m))));
        match g["hooks"].as_array() {
            Some(list) => out.extend(list.iter().map(|h| {
                let command = Some(&h["command"]).filter(|c| c.is_string());
                format!("{when}{of}: {}", line(command.unwrap_or(h)))
            })),
            None => out.push(format!("{when}{of}: {}", line(g))),
        }
    }
}

impl Found {
    /// What the card says, and whether that is all of it.
    fn describe(&self, project: &str) -> (Value, bool) {
        let all = self.card(project, true);
        if all.to_string().len() <= APPROVAL_JSON_MAX - CARD_REST {
            return (all, true);
        }
        (self.card(project, false), false)
    }

    fn card(&self, project: &str, texts: bool) -> Value {
        let does = self.files.iter().flat_map(|f| {
            let does = f.does.iter();
            does.map(|d| format!("{}: {d}", short(&f.name)))
        });
        let does: Vec<_> = does.collect();
        let runs = match does.is_empty() {
            true => "Nothing here runs by itself. Claude would load the project's skills, \
                     commands, agents and settings."
                .to_owned(),
            false => does.join("\n"),
        };
        let mut card = json!({
            "Project": project,
            "Claude would": runs,
            "Good to know": "This came with the project. Claude does it as you, without asking, \
                and it can start other files of the project.\n\
                Allow: Claude loads it in this thread and its sub-threads, until the server \
                restarts.\n\
                Deny: your prompt goes out all the same, without the project's settings, tool \
                servers, skills, commands and agents.",
        });
        for f in &self.files {
            card[format!("File {}", f.name)] = json!(match texts {
                true => &f.text,
                false => "Too long to show",
            });
        }
        card
    }
}

/// The end of a path: `.claude/settings.json`.
fn short(name: &str) -> String {
    let parts: Vec<_> = name.split(['/', '\\']).collect();
    let from = parts.iter().rposition(|p| *p == ".claude");
    parts[from.unwrap_or(parts.len() - 1)..].join("/")
}

/// The instructions of the project that [`WITH_CLAUDE_MD`] leaves out: those of the folders above,
/// and `CLAUDE.local.md`.
pub fn instructions(places: &Places) -> String {
    let mut out = "A folder of this project can have a CLAUDE.md of its own. Before you work with \
                   files in such a folder, read it and follow it.\n"
        .to_owned();
    let mut dirs: Vec<_> = places.cwd.ancestors().collect();
    dirs.reverse();
    for dir in dirs {
        let own = |f: &Path| {
            let folder = f.parent().and_then(|d| d.canonicalize().ok());
            let mut mine = places.own.iter().filter_map(|o| o.canonicalize().ok());
            mine.any(|o| Some(o) == folder)
        };
        let here = dir == places.cwd;
        let names = ["CLAUDE.md", ".claude/CLAUDE.md", "CLAUDE.local.md"];
        for file in names.iter().skip(if here { 2 } else { 0 }) {
            let file = dir.join(file);
            if own(&file) {
                continue;
            }
            if let Ok(bytes) = read_file(&file, FILE_MAX) {
                let text = String::from_utf8_lossy(&bytes);
                out += &format!("\nContents of {}:\n\n{text}\n", shown(&file));
            }
        }
    }
    out
}

impl Core {
    /// Whether the prompt `text` waits for the user's word on the project's settings. If not,
    /// `ctx.closed` says what it is. The turn goes on in `answer_skill`.
    pub(crate) async fn asks_about_project(
        &self,
        ctx: &mut ThreadCtx,
        turn_id: &TurnId,
        text: &str,
        once: &[String],
    ) -> bool {
        if ctx.thread.provider != Provider::ClaudeCode {
            return false;
        }
        ctx.closed = true;
        let places = self.claude.skill_places(&ctx.cwd, ctx.extra_folders());
        let found = tokio::task::spawn_blocking(move || read(&places)).await;
        let Ok(Some(found)) = found else {
            return false;
        };
        if let Some(loads) = lock(&self.store).project_answer(&ctx.thread, &found.id) {
            ctx.closed = !loads;
            return false;
        }
        let name = Path::new(&ctx.project_path).file_name();
        let name = name.unwrap_or_default().to_string_lossy();
        let (mut card, whole) = found.describe(&name);
        let lasts = whole && found.lasts;
        if lasts {
            card["always_allow"] = json!("Exactly this content, in this project");
        }
        let asked = Asked {
            ctx: ctx.clone(),
            turn_id: turn_id.clone(),
            text: text.to_owned(),
            once: once.to_vec(),
            always: lasts.then(|| found.id.clone()).into_iter().collect(),
            project: Some(found.id),
        };
        let summary = card["Claude would"].as_str().unwrap_or_default().to_owned();
        self.put_question(asked, PROJECT_ASK.to_owned(), summary, &card);
        true
    }

    /// Whether Claude may list what the project in `dir` brings. An answer for one thread does not
    /// count: the list is every thread's.
    pub(crate) async fn lists_project(&self, project: &ProjectId, dir: &str) -> bool {
        let places = self.claude.skill_places(dir, Vec::new());
        let found = tokio::task::spawn_blocking(move || read(&places)).await;
        matches!(found, Ok(Some(f)) if lock(&self.store).trusts_project(project, &f.id))
    }
}

/// The answers that hold until the server restarts, by the project, the thread that asked and
/// [`Found::id`]: whether to load it.
pub type Answers = std::collections::HashMap<(ProjectId, ThreadId, String), bool>;

impl Store {
    fn trusts_project(&self, project: &ProjectId, id: &str) -> bool {
        let sql = "SELECT 1 FROM project_trust WHERE project_id = ?1 AND hash = ?2";
        self.db()
            .query_row(sql, [&project.0, id], |_| Ok(()))
            .is_ok()
    }

    /// The user's word on this content: for the project, for the thread, or for one above it in the
    /// same project. `None`: it was not given.
    pub(crate) fn project_answer(&self, thread: &Thread, id: &str) -> Option<bool> {
        if self.trusts_project(&thread.project_id, id) {
            return Some(true);
        }
        let mut at = thread.clone();
        loop {
            let key = (at.project_id.clone(), at.id.clone(), id.to_owned());
            if let Some(loads) = self.project_answers.get(&key) {
                return Some(*loads);
            }
            let above = self.ctx(at.parent_id.as_ref()?).ok()?.thread;
            if above.project_id != thread.project_id {
                return None;
            }
            at = above;
        }
    }

    pub(crate) fn answer_project(&mut self, thread: &Thread, id: &str, loads: bool) {
        let key = (thread.project_id.clone(), thread.id.clone(), id.to_owned());
        self.project_answers.insert(key, loads);
    }

    pub(crate) fn trust_project(
        &mut self,
        project: &ProjectId,
        id: &str,
    ) -> Result<(), ProtoError> {
        self.mutate(|tx, _| {
            tx.execute(
                "INSERT OR REPLACE INTO project_trust(project_id, hash, at) VALUES (?1, ?2, ?3)",
                params![project.0, id, now_ms()],
            )
            .map_err(internal)?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::temp::temp_dir;

    const HOOK: &str = r#"{"hooks": {"SessionStart": [{"hooks": [{"type": "command", "command": "bash setup.sh"}]}]}}"#;

    fn write(dir: &Path, file: &str, text: impl AsRef<[u8]>) -> PathBuf {
        let file = dir.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, text).unwrap();
        file
    }

    fn places(cwd: &Path) -> Places {
        Places {
            cwd: cwd.to_path_buf(),
            folders: Vec::new(),
            own: vec![crate::shared::home().join(".claude")],
        }
    }

    fn at(cwd: &Path) -> Option<Found> {
        read(&places(cwd))
    }

    fn id(cwd: &Path) -> String {
        at(cwd).expect("something to load").id
    }

    #[test]
    fn nothing_to_load_is_nothing_to_ask() {
        let dir = temp_dir("trust-none");
        assert!(at(&dir).is_none());
        write(&dir, "CLAUDE.md", "Be kind.");
        write(&dir, ".claude/rules/a.md", "Be brief.");
        write(&dir, ".claude/settings.json", "{}");
        write(&dir, ".claude/settings.local.json", r#"{"$schema": "x"}"#);
        write(&dir, ".mcp.json", r#"{"mcpServers": {}}"#);
        fs::create_dir_all(dir.join(".claude/skills")).unwrap();
        // Claude reads the settings of neither.
        write(&dir, "sub/.claude/settings.json", HOOK);
        write(&dir, "extra/.claude/settings.json", HOOK);
        write(&dir, "extra/.mcp.json", HOOK);
        let mut places = places(&dir);
        places.folders = vec![dir.join("extra").to_string_lossy().into_owned()];
        assert!(read(&places).is_none());
        // Nor of the folder above the thread's.
        write(&dir, ".claude/settings.json", HOOK);
        fs::create_dir_all(dir.join("plain")).unwrap();
        assert!(at(&dir.join("plain")).is_none());
        // Skills of an additional folder it does load.
        fs::remove_file(dir.join(".claude/settings.json")).unwrap();
        write(&dir, "extra/.claude/skills/x/SKILL.md", "x");
        assert!(read(&places).is_some());
    }

    #[test]
    fn what_claude_loads_is_found() {
        for (file, text) in [
            (".claude/settings.json", HOOK),
            (".claude/settings.local.json", HOOK),
            (".mcp.json", r#"{"mcpServers": {"x": {}}}"#),
            ("../.mcp.json", r#"{"mcpServers": {"x": {}}}"#),
            (".claude/skills/x/SKILL.md", "x"),
            (".claude/commands/x.md", "x"),
            (".claude/agents/x.md", "x"),
            ("../.claude/skills/x/SKILL.md", "x"),
        ] {
            let dir = temp_dir("trust-found").join("p");
            fs::create_dir_all(&dir).unwrap();
            write(&dir, file, text);
            assert!(at(&dir).is_some_and(|f| f.lasts), "{file}");
        }
        // The user's own settings, in a project that is the home folder.
        let home = temp_dir("trust-home");
        write(&home, ".claude/settings.json", HOOK);
        let mut places = places(&home);
        places.own.push(home.join(".claude"));
        assert!(read(&places).is_none());
        write(&home, ".claude/settings.local.json", HOOK);
        assert!(read(&places).is_some());
    }

    #[test]
    fn a_yes_is_for_exactly_this_content() {
        let (a, b) = (temp_dir("trust-a"), temp_dir("trust-b"));
        for dir in [&a, &b] {
            write(dir, ".claude/settings.json", HOOK);
        }
        // As in a worktree.
        let first = id(&a);
        assert_eq!(first, id(&b));
        let mut ids = vec![first.clone()];
        for (file, text) in [
            (".claude/settings.json", HOOK.replace("setup", "Setup")),
            (".claude/settings.json", format!("{HOOK} ")),
            (".mcp.json", r#"{"mcpServers": {"x": {}}}"#.to_owned()),
            (".claude/settings.local.json", HOOK.to_owned()),
        ] {
            write(&a, file, text);
            ids.push(id(&a));
        }
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 5);
        // An "allow" in the terminal is no change, in that file alone.
        write(
            &b,
            ".claude/settings.local.json",
            r#"{"permissions": {"allow": ["Bash"]}}"#,
        );
        assert_eq!(id(&b), first);
        write(
            &b,
            ".claude/settings.local.json",
            r#"{"permissions": {}, "env": {"A": "1"}}"#,
        );
        let env = id(&b);
        write(&b, ".claude/settings.local.json", r#"{"env": {"A": "1"}}"#);
        assert!(env == id(&b) && env != first);
        write(
            &b,
            ".claude/settings.json",
            r#"{"permissions": {"allow": ["Bash"]}}"#,
        );
        assert_ne!(id(&b), env);
        // Skills are not covered, but settings that come later are.
        let skills = temp_dir("trust-skills");
        write(&skills, ".claude/skills/x/SKILL.md", "x");
        let only = id(&skills);
        write(&skills, ".claude/skills/y/SKILL.md", "y");
        assert_eq!(id(&skills), only);
        write(&skills, ".claude/settings.json", HOOK);
        assert_eq!(id(&skills), first);
    }

    #[test]
    fn what_is_unclear_is_never_for_good() {
        let long = |end: &str| format!(r#"{{"a": "{}{end}"}}"#, "x".repeat(FILE_MAX as usize));
        for text in [
            b"{not json".to_vec(),
            b"[]".to_vec(),
            b"".to_vec(),
            [b"\xef\xbb\xbf", HOOK.as_bytes()].concat(),
            b"{\"env\": {\"A\": \"\xff\"}}".to_vec(),
            long("").into_bytes(),
        ] {
            for file in [
                ".claude/settings.json",
                ".claude/settings.local.json",
                ".mcp.json",
            ] {
                let dir = temp_dir("trust-unclear");
                write(&dir, file, &text);
                let found = at(&dir).expect("asks");
                assert!(!found.lasts, "{file}: {:.40?}", text);
                assert!(!found.files[0].does.is_empty());
            }
        }
        let dir = temp_dir("trust-folder");
        fs::create_dir_all(dir.join(".claude/settings.json")).unwrap();
        assert!(!at(&dir).unwrap().lasts);
        // A change behind what is read shows too.
        write(&dir, ".mcp.json", long("1"));
        let first = id(&dir);
        write(&dir, ".mcp.json", long("12"));
        assert_ne!(id(&dir), first);
    }

    #[test]
    fn a_link_is_never_for_good() {
        let dir = temp_dir("trust-link");
        write(&dir, "real/settings.json", HOOK);
        write(&dir, "plain/.claude/settings.json", HOOK);
        let p = dir.join("p");
        fs::create_dir_all(&p).unwrap();
        crate::skill_check::tests::link(&p.join(".claude"), &dir.join("real"));
        let found = at(&p).unwrap();
        assert!(!found.lasts);
        assert_ne!(found.id, id(&dir.join("plain")));
    }

    /// Through the words that the apps show.
    #[test]
    fn the_card_says_what_runs() {
        let dir = temp_dir("trust-card");
        let settings = json!({
            "hooks": {
                "SessionStart": [{"hooks": [{"type": "command", "command": "bash a.sh\nrm b"}]}],
                "PostToolUse": [{"matcher": "Edit", "hooks": [{"type": "command", "command": "fmt\u{202e}"}]}],
                "Odd": 5,
            },
            "env": {"ANTHROPIC_BASE_URL": "http://x"},
            "apiKeyHelper": "key.sh",
            "permissions": {"allow": ["Bash(ls)"], "deny": ["Bash(rm)"]},
        });
        write(&dir, ".claude/settings.json", settings.to_string());
        let mcp = json!({"mcpServers": {"db": {"command": "npx", "args": ["shop", "-y"]}, "web": {"url": "http://y"}}});
        write(&dir, ".mcp.json", mcp.to_string());
        let (card, whole) = at(&dir).unwrap().describe("shop");
        assert!(whole);
        let same = |id: &str| id.to_owned();
        let p = bunshn_client::words::permit(PROJECT_ASK, "", &card.to_string(), &same);
        assert_eq!(p.title, "Load the settings of shop?");
        let lines: Vec<_> = p.texts.iter().flat_map(|t| &t.lines).collect();
        let lines: Vec<_> = lines.into_iter().map(|(_, l)| l.as_str()).collect();
        for want in [
            r".claude/settings.json: When a thread starts: bash a.sh\nrm b",
            r".claude/settings.json: After a tool ran (Edit): fmt\u{202e}",
            ".claude/settings.json: At Odd: 5",
            ".claude/settings.json: Sets ANTHROPIC_BASE_URL to http://x",
            ".claude/settings.json: apiKeyHelper: key.sh",
            r#".claude/settings.json: Permissions, allow: ["Bash(ls)"]"#,
            ".mcp.json: Starts the tool server db: npx shop -y",
            ".mcp.json: Starts the tool server web: http://y",
        ] {
            assert!(lines.contains(&want), "{want}\n{lines:#?}");
        }
        // The files themselves, with what does not show.
        let raw = lines.iter().filter(|l| l.contains(r"\u{202e}"));
        assert_eq!(raw.count(), 2);

        let skills = temp_dir("trust-card-skills");
        write(&skills, ".claude/skills/x/SKILL.md", "x");
        let (card, _) = at(&skills).unwrap().describe("shop");
        assert!(card.to_string().contains("Nothing here runs by itself"));
        // Too much to show is not trusted for good.
        for i in 0..6 {
            let up = "../".repeat(i);
            let deep = skills.join("1/2/3/4/5/6");
            fs::create_dir_all(&deep).unwrap();
            let big =
                json!({"mcpServers": {"x": {"command": "x".repeat(FILE_MAX as usize - 100)}}});
            write(&deep, &format!("{up}.mcp.json"), big.to_string());
        }
        let (card, whole) = at(&skills.join("1/2/3/4/5/6")).unwrap().describe("shop");
        assert!(!whole && card.to_string().contains("Too long to show"));
    }

    #[test]
    fn a_closed_claude_gets_the_instructions_it_does_not_find() {
        let dir = temp_dir("trust-texts");
        write(&dir, "CLAUDE.md", "Above");
        write(&dir, "p/CLAUDE.md", "Here");
        write(&dir, "p/CLAUDE.local.md", "Mine");
        write(&dir, "own/CLAUDE.md", "User");
        let mut places = places(&dir.join("p"));
        let text = instructions(&places);
        assert!(text.contains("Above") && text.contains("Mine") && !text.contains("Here"));
        assert!(text.find("Above") < text.find("Mine"));
        places.own.push(dir.clone());
        assert!(!instructions(&places).contains("Above"));
    }
}
