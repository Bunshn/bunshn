//! Whether Claude may load a project's own settings. With `-p` it never asks if a folder is to be
//! trusted: hooks, tool servers, `env` and `apiKeyHelper` in it take effect at once, in every
//! permission mode. So it starts [`CLOSED`] unless the user has said yes to exactly what is there
//! now. The lock is where Claude is started (`claude.rs`, `commands.rs`); the question is asked in
//! `Core::run_turn`, on the card of `skill_ask.rs`.
//!
//! In doubt it stays closed: what cannot be read or understood is asked about, and only for once.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use bunshn_client::words::{CANNOT_LOAD, PROJECT_ASK};
use bunshn_protocol::{ProjectId, ProtoError, Provider, Thread, ThreadId, TurnId};
use rusqlite::params;
use serde_json::{Map, Value, json};

use crate::{
    Core,
    acp_adapter::APPROVAL_JSON_MAX,
    marketplaces,
    near::{self, Near as _},
    skill_ask::{Asked, CARD_REST},
    skill_check::{
        MANIFEST, NOT_SHOWN, Places, all_text, escaped, gone, hash_of, head, inside, inside_as,
        label, main_checkout, read_file, repositories, rest_of, root_of, roots, shown,
        true_main_checkout,
    },
    store::{Store, ThreadCtx, internal, lock, now_ms},
};

mod others;
pub use others::{
    CodexSkills, Look, OPENCODE_CLOSED, agents_md, close_opencode, codex_has_project_skills,
    codex_skills, codex_trust, look,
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
/// The most bytes read of settings and lists of plugins, which may say where more is.
const READ_MAX: u64 = 20 << 20;
/// The most characters shown of one setting beside the whole file.
const LINE_MAX: usize = 500;
/// The most files of a folder whose size and time are looked at, and how deep.
const STAMP_MAX: usize = 50_000;
const STAMP_DEPTH: usize = 16;
/// What stands before the name of a file of the main checkout of a worktree.
const MAIN: &str = "main checkout: ";
/// What stands before that of an additional folder.
const EXTRA: &str = "additional folder: ";

/// Settings of an agent that make nothing run and allow nothing.
const AGENT_HARMLESS: [&str; 7] = [
    "name",
    "description",
    "color",
    "tools",
    "disallowedTools",
    "maxTurns",
    "background",
];

/// What a project would have Claude load.
#[derive(Debug, Clone)]
pub struct Found {
    files: Vec<File>,
    /// Names exactly this content: the SHA-256 of all that a yes covers.
    pub id: String,
    /// All of it was read and understood, so a yes can be for good.
    lasts: bool,
    /// Bunshn cannot find all that would run, so not even a yes for once would be one: it only goes
    /// on without.
    pub blocked: bool,
    /// The same, but another harness asks, which that does not hold back.
    without_claude: bool,
    /// The files of the other harnesses.
    others: Vec<(Provider, File)>,
    /// The harnesses that would load something.
    pub loads: Vec<Provider>,
    /// Those of `others` are all skills.
    only_skills: bool,
}

#[derive(Debug, Clone, PartialEq)]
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
    /// The settings of an additional folder: Claude takes only [`PLUGINS`] from them.
    Extra,
}

const PLUGINS: [&str; 2] = ["enabledPlugins", "extraKnownMarketplaces"];

/// What Claude would load in `places`. `None`: nothing, so there is nothing to ask.
pub fn read(places: &Places) -> Option<Found> {
    near::opened(places.dirs(), || find(places))
}

fn find(places: &Places) -> Option<Found> {
    let mut reading = Reading::default();
    let claude = places.cwd.join(".claude");
    let same = |a: &Path, b: &Path| a.real_path().is_ok_and(|a| b.real_path().ok() == Some(a));
    // In the user's home it is the user's own, which always loads.
    let own = |claude: &Path| places.own.iter().any(|own| same(own, claude));
    reading.root = root_of(&places.cwd, &places.cwd);
    let dirs = [places.cwd.clone()].into_iter();
    let dirs: Vec<_> = dirs
        .chain(places.folders.iter().map(PathBuf::from))
        .collect();
    // Around the nearest one there can be the user's.
    let repos = dirs
        .iter()
        .filter_map(|dir| repositories(dir).into_iter().next());
    let repos = repos.collect();
    let dirs = dirs.iter().filter_map(|dir| dir.real_path().ok()).collect();
    reading.project = (dirs, repos);
    if !own(&claude) {
        reading.file(&claude.join("settings.json"), "", Kind::Settings);
    }
    reading.file(&claude.join("settings.local.json"), "", Kind::Local);
    let real = places.cwd.real_path().ok();
    // Elsewhere a worktree has that of its main checkout too.
    if cfg!(not(windows)) {
        for dir in places.cwd.ancestors() {
            let Some(main) = main_checkout(dir) else {
                continue;
            };
            let below = places.cwd.strip_prefix(dir).unwrap_or(Path::new(""));
            for at in [main.clone(), main.join(below)] {
                reading.root = root_of(&places.cwd, &at);
                let file = at.join(".claude/settings.local.json");
                reading.file(&file, MAIN, Kind::Local);
            }
        }
    }
    let mut seen = Vec::new();
    for cwd in [Some(places.cwd.clone()), real].into_iter().flatten() {
        for dir in cwd.ancestors() {
            let id = dir.real_path().unwrap_or_else(|_| dir.to_path_buf());
            if !seen.contains(&id) {
                let above = if seen.is_empty() {
                    ""
                } else {
                    "folder above: "
                };
                seen.push(id);
                reading.root = root_of(&places.cwd, dir);
                reading.file(&dir.join(".mcp.json"), above, Kind::Mcp);
            }
        }
    }
    for folder in &places.folders {
        let claude = Path::new(folder).join(".claude");
        reading.root = root_of(&places.cwd, Path::new(folder));
        for name in ["settings.json", "settings.local.json"] {
            if name != "settings.json" || !own(&claude) {
                reading.file(&claude.join(name), EXTRA, Kind::Extra);
            }
        }
    }
    reading.plugins_and_agents(places);
    reading.remembered(places);
    reading.marketplaces(&places.cwd);
    let more = || {
        let kinds = ["skills", "commands", "agents"];
        let all = roots("", places).into_iter();
        all.flat_map(|r| kinds.map(|k| r.join(".claude").join(k)))
            .any(|dir| match near::read_dir(dir) {
                Ok(mut list) => list.next().is_some(),
                Err(e) => !gone(&e),
            })
    };
    let claude = !reading.files.is_empty() || more();
    let (others, mut loads) = reading.others(places);
    if claude {
        loads.push(Provider::ClaudeCode);
    }
    if loads.is_empty() {
        return None;
    }
    if reading.blocked {
        // Never the content that an earlier yes was for.
        reading.covered.push(("blocked".to_owned(), Vec::new()));
    }
    Some(Found {
        id: hash_of(b"", &reading.covered),
        files: reading.files,
        lasts: !reading.unclear && !reading.blocked,
        blocked: reading.blocked,
        without_claude: false,
        others,
        loads,
        only_skills: reading.only_skills,
    })
}

#[derive(Default)]
struct Reading {
    files: Vec<File>,
    /// What the yes is for: each file's place and content.
    covered: Vec<(String, Vec<u8>)>,
    unclear: bool,
    /// See [`Found::blocked`].
    blocked: bool,
    /// The paths of marketplaces, each with the folder whose settings name it.
    markets: Vec<Market>,
    /// The marketplaces of the plugins that the settings turn on.
    enabled: Vec<String>,
    /// Of these some may be from this file, which is not shown.
    enabled_by: Option<String>,
    /// The folder that is looked at now. Nothing outside of it is shown.
    root: Option<PathBuf>,
    /// What is read now is named by something that is not shown: all that is said is this name.
    secret: Option<String>,
    /// That is the user's own: all of it is covered, so a yes to it can be for good.
    own: bool,
    /// The folders of the project without links, and the repositories of these.
    project: (Vec<PathBuf>, Vec<PathBuf>),
    /// What the settings of the other harnesses name (`others.rs`).
    named: others::Named,
    /// See [`Found::only_skills`].
    only_skills: bool,
}

/// A marketplace on this computer that some settings name.
struct Market {
    /// The folder of these.
    folder: PathBuf,
    path: String,
    /// These settings, if they are not shown.
    secret: Option<String>,
    /// See [`Reading::own`].
    own: bool,
}

/// A plugin of a marketplace.
struct Plugin {
    /// Its folder without links.
    id: PathBuf,
    dir: PathBuf,
    place: &'static str,
    of: String,
    /// What each list says of it: several can name one folder.
    entries: Vec<Value>,
    /// What names it, if that is not shown.
    secret: Option<String>,
    /// See [`Reading::own`].
    own: bool,
}

/// Why a path to another computer blocks.
const AWAY: &str = "This is on another computer or a device, where Bunshn does not look";

/// Said of a marketplace that the user has added to Claude.
const OWN: &str = "Loads the plugins of it that the settings turn on. You added it to Claude, so \
    what is in it is not shown. If it changes, you are asked again";

/// The JSON in a file, as Claude reads it.
fn parse(bytes: &[u8]) -> Option<Value> {
    let text = String::from_utf8_lossy(bytes);
    serde_json::from_str(text.strip_prefix('\u{feff}').unwrap_or(&text)).ok()
}

/// Whether there is nothing, also since nothing can have such a name.
fn missing(e: &io::Error) -> bool {
    use io::ErrorKind::{InvalidFilename, InvalidInput};
    gone(e) || matches!(e.kind(), InvalidFilename | InvalidInput)
}

/// Whether `path` is in `dir`, whatever links lead there.
fn holds(dir: &Path, path: &Path) -> bool {
    let real = |p: &Path| p.real_path().unwrap_or_else(|_| p.to_path_buf());
    real(path).starts_with(real(dir))
}

impl Reading {
    /// Say something on the card, once.
    fn add(&mut self, mut f: File) {
        if let Some(name) = &self.secret {
            self.unclear |= !self.own;
            f = File {
                name: name.clone(),
                text: String::new(),
                does: match f.does.iter().any(|d| d == AWAY || d.contains(near::WHY)) {
                    true => vec![AWAY.to_owned()],
                    false if self.own => vec![OWN.to_owned()],
                    false => vec![NOT_SHOWN.to_owned()],
                },
            };
        }
        if !self.files.contains(&f) {
            self.files.push(f);
        }
    }

    fn file(&mut self, path: &Path, place: &str, kind: Kind) {
        let meta = match near::symlink_metadata(path) {
            Err(e) if gone(&e) => return,
            meta => meta,
        };
        let last = path.file_name().unwrap_or_default().to_string_lossy();
        let role = format!("{place}{last}");
        let mut unclear = Vec::new();
        let folder = path.parent().filter(|_| kind != Kind::Mcp);
        let folder = folder.and_then(|dir| near::symlink_metadata(dir).ok());
        if [meta.as_ref().ok(), folder.as_ref()]
            .into_iter()
            .flatten()
            .any(|m| m.file_type().is_symlink())
        {
            unclear.push("It is a link to a file elsewhere".to_owned());
        }
        let out = !inside(self.root.as_ref(), path);
        if out {
            unclear.push(NOT_SHOWN.to_owned());
        }
        let bytes = read_file(path, READ_MAX + 1).unwrap_or_else(|e: io::Error| {
            unclear.push(format!("It cannot be read: {e}"));
            Vec::new()
        });
        self.cover_link(path);
        let all = bytes.len() as u64 <= READ_MAX;
        if bytes.len() as u64 > FILE_MAX {
            unclear.push("It is too long to look through".to_owned());
        }
        if !all {
            // What is behind it is not in the hash; this is what shows that it changed.
            let meta = near::metadata(path).ok();
            let meta = meta.map(|m| (m.len(), m.modified().ok()));
            self.covered
                .push((format!("{role} long"), format!("{meta:?}").into_bytes()));
        }
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(FILE_MAX as usize)]);
        let text = text.into_owned();
        if std::str::from_utf8(&bytes).is_err() {
            unclear.push("Not all of it is text".to_owned());
        }
        if unclear.is_empty() && bytes.trim_ascii().is_empty() {
            return;
        }
        let value = parse(&bytes).filter(|_| all);
        let mut value = value.filter(Value::is_object);
        if let (Kind::Extra, Some(Value::Object(v))) = (kind, &mut value) {
            v.retain(|k, _| PLUGINS.contains(&k.as_str()));
        }
        if let (true, Some(v), Some(folder)) = (kind != Kind::Mcp, &value, path.ancestors().nth(2))
        {
            self.enabled.extend(marketplaces::enabled(v));
            let secret = out.then(|| label(path));
            let paths = marketplaces::paths(v).into_iter();
            self.markets.extend(paths.map(|path| Market {
                folder: folder.to_path_buf(),
                path,
                secret: secret.clone(),
                own: false,
            }));
            self.enabled_by = self.enabled_by.take().or(secret);
        }
        // Such settings could name more that runs, which would change unseen.
        self.blocked |= value.is_none() && kind != Kind::Mcp;
        let does = match &value {
            None => {
                unclear.push("Bunshn cannot tell what it does".to_owned());
                Vec::new()
            }
            _ if !unclear.is_empty() => Vec::new(),
            Some(v) if says_nothing(v, kind) => return,
            Some(v) if kind == Kind::Mcp => servers(v),
            Some(v) => settings(v),
        };
        match value {
            Some(mut v) if matches!(kind, Kind::Local | Kind::Extra) && unclear.is_empty() => {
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
        self.add(File {
            name: label(path),
            text: if out { String::new() } else { text },
            does: unclear.into_iter().chain(does).collect(),
        });
    }

    /// What runs beside the settings files in a folder that the user trusts: a plugin in a skill's
    /// folder, and the hooks and tool servers of an agent.
    fn plugins_and_agents(&mut self, places: &Places) {
        let real = places.cwd.real_path().ok();
        let place = |root: &PathBuf| {
            let cwds = [Some(&places.cwd), real.as_ref()].into_iter().flatten();
            match () {
                () if cwds.clone().any(|cwd| cwd == root) => "",
                () if places.folders.iter().any(|f| Path::new(f) == root) => EXTRA,
                () if cwds.clone().any(|cwd| cwd.starts_with(root)) => "folder above: ",
                () => MAIN,
            }
        };
        let mut all: Vec<_> = roots("", places)
            .into_iter()
            .map(|root| (place(&root), root.join(".claude")))
            .collect();
        // Last: what a worktree has too is not listed again.
        all.sort_by_key(|(place, _)| *place == MAIN);
        for (place, claude) in all {
            self.root = root_of(&places.cwd, claude.parent().unwrap_or(&claude));
            let skills = claude.join("skills");
            self.secret = (!inside(self.root.as_ref(), &skills)).then(|| label(&skills));
            for dir in self.entries(&skills, place) {
                let mark = near::symlink_metadata(dir.join(".claude-plugin"));
                if mark.is_err_and(|e| gone(&e)) {
                    continue;
                }
                let name = escaped(dir.file_name().unwrap_or_default());
                let of = format!(".claude/skills/{name}");
                match rest_of(&dir, &dir) {
                    Ok(files) => {
                        let does = plugin(&files);
                        self.folder(&dir, place, &of, files, does);
                    }
                    Err(e) => self.unread(&dir, place, &of, &e),
                }
            }
            self.secret = None;
            let agents = claude.join("agents");
            if near::symlink_metadata(&agents).is_err_and(|e| gone(&e)) {
                continue;
            }
            match rest_of(&agents, &agents) {
                Ok(files) => {
                    for (name, bytes) in files {
                        if !name.to_lowercase().ends_with(".md") {
                            continue;
                        }
                        let (does, clear) = agent(&String::from_utf8_lossy(&bytes));
                        self.unclear |= !clear;
                        if !does.is_empty() {
                            let file = vec![(name, bytes)];
                            self.folder(&agents, place, ".claude/agents", file, does);
                        }
                    }
                }
                Err(e) => self.unread(&agents, place, ".claude/agents", &e),
            }
        }
    }

    /// Claude knows the marketplaces that it took before by name: the settings need no path.
    fn remembered(&mut self, places: &Places) {
        self.enabled.sort();
        self.enabled.dedup();
        if self.enabled.is_empty() {
            return;
        }
        for own in &places.own {
            let file = own.join("plugins/known_marketplaces.json");
            let known = match read_file(&file, READ_MAX) {
                Err(e) if gone(&e) => continue,
                read => read.ok().and_then(|bytes| parse(&bytes)),
            };
            let Some(known) = known else {
                self.block(
                    &label(&file),
                    "Bunshn cannot tell which marketplaces Claude has",
                );
                continue;
            };
            let settings = read_file(&own.join("settings.json"), READ_MAX).ok();
            let settings = settings.and_then(|b| parse(&b)).unwrap_or_default();
            let paths = self.enabled.iter();
            let paths =
                paths.filter_map(|name| Some((name, marketplaces::local(&known[name]["source"])?)));
            let root = places.cwd.real_path().ok();
            let markets = paths.map(|(name, path)| {
                // Where the user has it is not the project's to know.
                let shown = !marketplaces::elsewhere(&path)
                    && inside(root.as_ref(), &places.cwd.join(&path));
                let own = !shown
                    && self.enabled_by.is_none()
                    && marketplaces::added(&settings, name, &path)
                    && !self.of_the_project(Path::new(&path));
                let whose = if own { "your own " } else { "" };
                let named = || format!("{whose}marketplace {}", escaped(name.as_ref()));
                Market {
                    folder: places.cwd.clone(),
                    path,
                    secret: self.enabled_by.clone().or((!shown).then(named)),
                    own,
                }
            });
            let markets: Vec<_> = markets.collect();
            self.markets.extend(markets);
        }
    }

    /// Whether `path` is in the project or in a worktree of its repository, wherever links lead: who
    /// writes the one can write the other.
    fn of_the_project(&self, path: &Path) -> bool {
        let Ok(real) = path.real_path() else {
            return true;
        };
        let (dirs, repos) = &self.project;
        dirs.iter().any(|dir| real.starts_with(dir))
            || repositories(&real).iter().any(|r| repos.contains(r))
    }

    /// Nothing is loaded, because of `what`.
    fn block(&mut self, what: &str, why: &str) {
        self.blocked = true;
        self.note(what, why);
    }

    fn note(&mut self, what: &str, why: &str) {
        self.add(File {
            name: what.to_owned(),
            text: String::new(),
            does: vec![why.to_owned()],
        });
    }

    /// The marketplaces that the settings take from this computer, with every plugin in them:
    /// Claude runs them as they are now.
    fn marketplaces(&mut self, cwd: &Path) {
        let id = |path: &Path| path.real_path().unwrap_or_else(|_| path.to_path_buf());
        let mut lists = Vec::new();
        let mut plugins: Vec<Plugin> = Vec::new();
        for market in std::mem::take(&mut self.markets) {
            let (folder, path) = (market.folder, market.path);
            let named = escaped(path.as_ref());
            self.secret = market.secret.clone();
            self.own = market.own;
            if marketplaces::elsewhere(&path) {
                self.block(&named, AWAY);
                continue;
            }
            if near::odd(&path) {
                self.unclear = true;
                self.note(
                    &named,
                    &format!("Bunshn cannot tell where it is: {}", near::ODD),
                );
                for at in marketplaces::places(&path, &folder, cwd) {
                    let role = format!("marketplace {path} {} odd", at.nth);
                    self.covered.push((role, stamp(&at.root).into_bytes()));
                }
                continue;
            }
            let mut found = false;
            for at in marketplaces::places(&path, &folder, cwd) {
                if near::metadata(&at.list).is_err_and(|e| missing(&e)) {
                    continue;
                }
                found = true;
                if !at.list.ends_with(marketplaces::LIST) {
                    // It is a file, and Claude takes the list of the folder two above it.
                    self.block(&named, "Bunshn cannot tell which marketplace this is");
                    continue;
                }
                let list_id = id(&at.list);
                if lists.contains(&list_id) {
                    continue;
                }
                lists.push(list_id);
                let place = if at.main { MAIN } else { "" };
                self.root = market_root(cwd, at.main);
                let hidden = !inside(self.root.as_ref(), &at.list);
                self.secret = market.secret.clone().or(hidden.then(|| named.clone()));
                let of = format!("marketplace {path} {}", at.nth);
                let bytes = match read_file(&at.list, READ_MAX + 1) {
                    Ok(bytes) if bytes.len() as u64 <= READ_MAX => bytes,
                    read => {
                        let e = read.err();
                        let e = e.unwrap_or_else(|| io::Error::other("it is too long"));
                        self.blocked = true;
                        self.unread(&at.root, place, &of, &e);
                        continue;
                    }
                };
                self.unclear |= bytes.len() as u64 > FILE_MAX;
                let list = parse(&bytes).unwrap_or_default();
                let mut does = offers(&list);
                if !list["plugins"].is_array() {
                    self.blocked = true;
                    does.push("Bunshn cannot tell what it offers".to_owned());
                }
                for p in marketplaces::plugins(&list, &at.root) {
                    if p.elsewhere {
                        self.block(&format!("{named}: {}", escaped(p.name.as_ref())), AWAY);
                    } else if p.odd {
                        self.unclear = true;
                        let name = word(p.name);
                        let why = near::ODD;
                        does.push(format!(
                            "Bunshn cannot tell where the plugin {name} is: {why}"
                        ));
                        for (way, dir) in p.dirs.iter().enumerate() {
                            let role = format!("{of}: {} {way} odd", p.name);
                            self.covered.push((role, stamp(dir).into_bytes()));
                        }
                        continue;
                    } else if p.dirs.is_empty() {
                        self.unclear = true;
                        does.push(format!("Bunshn cannot find the plugin {}", word(p.name)));
                    }
                    for (way, dir) in p.dirs.into_iter().enumerate() {
                        let id = id(&dir);
                        match plugins.iter_mut().find(|p| p.id == id) {
                            Some(known) => {
                                known.entries.push(p.entry.clone());
                                known.secret = known.secret.take().or(self.secret.clone());
                                known.own &= self.own;
                            }
                            None => plugins.push(Plugin {
                                id,
                                dir,
                                place,
                                of: format!("{of}: {} {way}", p.name),
                                entries: vec![p.entry.clone()],
                                secret: self.secret.clone(),
                                own: self.own,
                            }),
                        }
                    }
                }
                let dir = at.list.parent().unwrap_or(&at.root);
                let name = at.list.file_name().unwrap_or_default().to_string_lossy();
                self.folder(dir, place, &of, vec![(name.into_owned(), bytes)], does);
            }
            self.secret = market.secret;
            if !found {
                self.unclear = true;
                self.own = false;
                self.note(&named, "Bunshn finds no marketplace there");
            }
        }
        // Of a worktree the main checkout too: a plugin that is the project itself is either.
        let real = cwd.real_path().unwrap_or_else(|_| cwd.to_path_buf());
        let mains = real.ancestors().filter_map(main_checkout);
        let work: Vec<_> = mains.chain([cwd.to_path_buf()]).collect();
        for p in plugins {
            self.secret = p.secret.clone();
            self.own = p.own;
            self.market_plugin(&p, &work);
        }
        (self.secret, self.own) = (None, false);
    }

    /// `work`: the folders that change all the time.
    fn market_plugin(&mut self, p: &Plugin, work: &[PathBuf]) {
        let (dir, place, of) = (&p.dir, p.place, &p.of);
        self.root = market_root(&work[work.len() - 1], place == MAIN);
        let whole = |dir: &Path| work.iter().any(|w| holds(dir, w));
        if self.own && whole(dir) {
            // Below only what Claude loads by itself is covered.
            (self.own, self.unclear) = (false, true);
        }
        if !whole(dir) {
            return match rest_of(dir, dir) {
                Ok(files) => {
                    let does = plugin(&files);
                    self.folder(dir, place, of, files, does);
                }
                Err(e) => self.unread(dir, place, of, &e),
            };
        }
        let file = dir.join(MANIFEST);
        if near::symlink_metadata(&file).is_ok() && !inside(self.root.as_ref(), &file) {
            self.secret = self.secret.take().or(Some(label(dir)));
        }
        let manifest = match read_file(&file, FILE_MAX + 1) {
            Err(e) if gone(&e) => Some(Value::Null),
            Ok(bytes) if bytes.len() as u64 <= FILE_MAX => parse(&bytes),
            _ => None,
        };
        let Some(manifest) = manifest else {
            return self.block(
                &label(&file),
                "Bunshn cannot tell what this plugin loads of the project",
            );
        };
        let mut files = Vec::new();
        let says: Vec<_> = p.entries.iter().chain([&manifest]).collect();
        for (part, sure) in marketplaces::parts(&says) {
            let at = dir.join(&part);
            if near::odd(&part) {
                if near::exact_metadata(&at).is_ok() || near::metadata(&at).is_ok() {
                    let e = io::Error::other(near::ODD);
                    self.unread(&at, place, &format!("{of}/{part}"), &e);
                }
                continue;
            }
            let read = match near::metadata(&at) {
                Err(e) if missing(&e) => continue,
                Err(e) => Err(e),
                Ok(_) if whole(&at) => {
                    if sure {
                        self.block(
                            &label(&at),
                            "A plugin loads this, which is all of the project",
                        );
                    }
                    continue;
                }
                Ok(m) if m.is_dir() => rest_of(&at, &at).map(|all| {
                    let named = all.into_iter().map(|(n, b)| (format!("{part}/{n}"), b));
                    named.collect()
                }),
                Ok(_) => read_file(&at, FILE_MAX + 1).and_then(|b| {
                    let fits = b.len() as u64 <= FILE_MAX;
                    fits.then(|| vec![(part.clone(), b)])
                        .ok_or_else(|| io::Error::other("it is too long"))
                }),
            };
            match read {
                Ok(more) => files.extend(more),
                Err(e) => self.unread(&at, place, &format!("{of}/{part}"), &e),
            }
        }
        files.sort();
        files.dedup();
        let does = plugin(&files);
        self.folder(dir, place, of, files, does);
    }

    /// The entries of `dir` in order; none if there is no such folder.
    fn entries(&mut self, dir: &Path, place: &str) -> Vec<PathBuf> {
        let list = near::read_dir(dir).and_then(|list| {
            let list = list.map(|e| e.map(|e| e.path()));
            list.collect::<io::Result<Vec<_>>>()
        });
        match list {
            Ok(mut list) => {
                list.sort();
                list
            }
            Err(e) if gone(&e) => Vec::new(),
            Err(e) => {
                self.unread(dir, place, ".claude/skills", &e);
                Vec::new()
            }
        }
    }

    /// Cover `files` of the folder `dir`, which is `of` in the project.
    fn folder(
        &mut self,
        dir: &Path,
        place: &str,
        of: &str,
        files: Vec<(String, Vec<u8>)>,
        mut does: Vec<String>,
    ) {
        let role = |place: &str, name: &str| format!("{place}{of}/{name}");
        let known = |(name, bytes): &(String, Vec<u8>)| {
            let mut covered = self.covered.iter();
            covered.any(|(r, b)| *r == role("", name) && b == bytes)
        };
        if place == MAIN && files.iter().all(known) {
            return;
        }
        let shows = |name: &str| inside_as(self.root.as_ref(), dir, name);
        let shows: Vec<_> = files.iter().map(|(name, _)| shows(name)).collect();
        // A link can lead back into the project, and that is not the user's own.
        if self.own {
            let real = |(name, _): &(String, Vec<u8>)| {
                let real = dir.join(name).real_path().ok()?;
                real.parent().map(Path::to_path_buf)
            };
            // Many files are in one folder.
            let dirs: Option<std::collections::BTreeSet<_>> = files.iter().map(real).collect();
            let theirs = |dirs: std::collections::BTreeSet<PathBuf>| {
                dirs.iter().any(|dir| self.of_the_project(dir))
            };
            self.unclear |= dirs.is_none_or(theirs);
        }
        if shows.contains(&false) {
            // Also what was said of it has its text.
            self.unclear |= !self.own;
            does = vec![NOT_SHOWN.to_owned()];
        } else if !all_text(&files) {
            self.unclear = true;
            does.push("Not all of its files are text".to_owned());
        }
        // Each line stands with the folder, or with the one file.
        let one = files.len() == 1 && shows[0];
        if !one {
            self.add(File {
                name: label(dir),
                text: String::new(),
                does: std::mem::take(&mut does),
            });
        }
        for ((name, bytes), shows) in files.into_iter().zip(shows) {
            if !shows {
                self.covered.push((role(place, &name), bytes));
                continue;
            }
            self.add(File {
                name: label(&dir.join(&name)),
                text: String::from_utf8_lossy(&bytes).into_owned(),
                does: std::mem::take(&mut does),
            });
            self.covered.push((role(place, &name), bytes));
        }
    }

    /// Cover where a link leads that is not followed: another one asks again.
    fn cover_link(&mut self, path: &Path) {
        if let Some(to) = near::away(path) {
            self.covered.push(("link".to_owned(), to.into_bytes()));
        }
    }

    /// Cover a folder that was not read to the end.
    fn unread(&mut self, dir: &Path, place: &str, of: &str, e: &io::Error) {
        self.unclear = true;
        self.own = false;
        self.cover_link(dir);
        let role = format!("{place}{of} unread");
        self.covered.push((role, stamp(dir).into_bytes()));
        self.add(File {
            name: label(dir),
            text: String::new(),
            does: vec![format!("Not all of it can be read: {e}")],
        });
    }
}

/// What of a marketplace can be shown: what is in the project, or in its main checkout.
fn market_root(cwd: &Path, main: bool) -> Option<PathBuf> {
    if !main {
        return cwd.real_path().ok();
    }
    let real = cwd.real_path().ok()?;
    let main = real.ancestors().find_map(true_main_checkout)?;
    main.real_path().ok()
}

/// Whether Claude does the same without the file.
fn says_nothing(v: &Value, kind: Kind) -> bool {
    let mut left = v.as_object().into_iter().flatten().filter(|(k, v)| {
        let none = kind == Kind::Mcp && *k == "mcpServers" && **v == json!({});
        *k != "$schema" && !none
    });
    left.next().is_none()
}

/// `text`, cut if it is long.
fn cut(text: String) -> String {
    match text.char_indices().nth(LINE_MAX) {
        Some((end, _)) => format!("{}… (cut here, the file has all of it)", &text[..end]),
        None => text,
    }
}

/// A value on one line.
fn line(v: &Value) -> String {
    let text = v.as_str().map_or_else(|| v.to_string(), str::to_owned);
    cut(text.replace('\n', "\\n").replace('\r', "\\r"))
}

/// A name or an argument, in quotes if it could be taken for more than one.
fn word(text: &str) -> String {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_./@=+:,%~$\\|*".contains(c);
    match !text.is_empty() && text.chars().all(plain) {
        true => cut(text.to_owned()),
        false => cut(json!(text).to_string()),
    }
}

/// Every field of `v` as it is written, but for those that `said` names.
fn fields(v: &Map<String, Value>, said: &[&str]) -> Vec<String> {
    let rest = v.iter().filter(|(k, _)| !said.contains(&k.as_str()));
    // First what it says it is.
    let (kind, rest): (Vec<_>, Vec<_>) = rest.partition(|(k, _)| *k == "type");
    let all = kind.into_iter().chain(rest);
    all.map(|(k, v)| format!("{}: {}", word(k), cut(v.to_string())))
        .collect()
}

/// What the servers of a `.mcp.json` are. The `type` says which fields count; the others stand
/// there too.
fn servers(v: &Value) -> Vec<String> {
    let Some(list) = v["mcpServers"].as_object() else {
        return vec![line(v)];
    };
    let one = |(name, s): (&String, &Value)| {
        let name = word(name);
        let Some(all) = s.as_object() else {
            return format!("Has a tool server {name}: {}", line(s));
        };
        let kind = all.get("type").map(|t| t.as_str().unwrap_or("?"));
        let args = s["args"].as_array();
        let args = args.and_then(|a| a.iter().map(Value::as_str).collect::<Option<Vec<_>>>());
        let (does, said): (_, &[&str]) = match (kind, s["command"].as_str(), s["url"].as_str()) {
            (None | Some("stdio"), Some(command), _) => {
                let words = [command].into_iter().chain(args.iter().flatten().copied());
                let words: Vec<_> = words.map(word).collect();
                let does = format!("Starts the tool server {name}: {}", words.join(" "));
                match args {
                    Some(_) => (does, &["type", "command", "args"]),
                    None => (does, &["type", "command"]),
                }
            }
            (Some("http" | "sse" | "ws"), _, Some(url)) => (
                format!("Connects to the tool server {name} at {}", word(url)),
                &["url"],
            ),
            _ => {
                return format!("Has a tool server {name}: {}", fields(all, &[]).join("; "));
            }
        };
        [does]
            .into_iter()
            .chain(fields(all, said))
            .collect::<Vec<_>>()
            .join("; ")
    };
    let more = v.as_object().map(|v| fields(v, &["mcpServers", "$schema"]));
    list.iter()
        .map(one)
        .chain(more.into_iter().flatten())
        .collect()
}

/// What the settings make Claude do. One that Bunshn does not know is named too.
fn settings(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for (key, value) in v.as_object().into_iter().flatten() {
        match (key.as_str(), value) {
            ("$schema", _) => {}
            ("hooks", Value::Object(events)) => {
                for (event, groups) in events {
                    hooks(event, groups, &mut out);
                }
            }
            ("env", Value::Object(vars)) => {
                let set = |(k, v): (&String, &Value)| format!("Sets {} to {}", word(k), line(v));
                out.extend(vars.iter().map(set));
            }
            ("permissions", Value::Object(rules)) => {
                let rule =
                    |(k, v): (&String, &Value)| format!("Permissions, {}: {}", word(k), line(v));
                out.extend(rules.iter().map(rule));
            }
            _ => out.push(format!("{}: {}", word(key), line(value))),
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
        other => &format!("At {}", word(other)),
    };
    let Some(groups) = groups.as_array() else {
        return out.push(format!("{when}: {}", line(groups)));
    };
    for group in groups {
        let (Some(all), Some(list)) = (group.as_object(), group["hooks"].as_array()) else {
            out.push(format!("{when}: {}", line(group)));
            continue;
        };
        let mut said = vec!["hooks"];
        let mut of = String::new();
        if let Some(m) = group["matcher"].as_str() {
            said.push("matcher");
            if !m.is_empty() {
                of = format!(" ({})", word(m));
            }
        }
        let rest = fields(all, &said);
        for h in list {
            let parts: Vec<_> = hook(h).into_iter().chain(rest.clone()).collect();
            out.push(format!("{when}{of}: {}", parts.join("; ")));
        }
    }
}

/// One hook by its `type`, with every other field it has: Claude ignores a `command` beside a
/// `url`, and the user must not take it for what runs.
fn hook(h: &Value) -> Vec<String> {
    let Some(all) = h.as_object() else {
        return vec![line(h)];
    };
    let text = |key: &str| h[key].as_str();
    let (does, said) = match (text("type"), text("command"), text("url")) {
        (Some("command"), Some(command), _) => (line(&json!(command)), "command"),
        (Some("http"), _, Some(url)) => (format!("Sends what happens to {}", word(url)), "url"),
        _ => return fields(all, &[]),
    };
    let rest = fields(all, &["type", said]);
    [does].into_iter().chain(rest).collect()
}

/// What a plugin brings, as far as Bunshn can tell; its files are all on the card.
fn plugin(files: &[(String, Vec<u8>)]) -> Vec<String> {
    let mut out =
        vec!["It is a plugin: its hooks, tool servers and commands run without asking".to_owned()];
    for (name, bytes) in files {
        if !name.to_lowercase().ends_with(".json") {
            continue;
        }
        let Some(v) = parse(bytes) else {
            out.push(format!("{}: Bunshn cannot tell what it does", word(name)));
            continue;
        };
        let mut does = Vec::new();
        if let Some(events) = v["hooks"].as_object() {
            for (event, groups) in events {
                hooks(event, groups, &mut does);
            }
        }
        if v["mcpServers"].is_object() {
            does.extend(servers(&json!({"mcpServers": v["mcpServers"]})));
        }
        if let Some(all) = v.as_object() {
            let said: Vec<_> = ["hooks", "mcpServers"]
                .into_iter()
                .filter(|k| v[k].is_object())
                .collect();
            does.extend(fields(all, &said));
        }
        out.extend(does.into_iter().map(|d| format!("{}: {d}", word(name))));
    }
    out
}

/// What the list of a marketplace says of each plugin.
fn offers(list: &Value) -> Vec<String> {
    let all = list["plugins"].as_array().into_iter().flatten();
    let one = |p: &Value| {
        let name = word(p["name"].as_str().unwrap_or("?"));
        let says = p.as_object().map(|p| fields(p, &["name", "description"]));
        let says = says.unwrap_or_else(|| vec![line(p)]);
        format!("Offers the plugin {name}: {}", says.join("; "))
    };
    all.map(one).collect()
}

/// What an agent's file sets that is more than a text and a choice of model and tools.
fn agent(text: &str) -> (Vec<String>, bool) {
    let (keys, clear) = head(text);
    let more = keys.iter().filter(|(k, _)| !AGENT_HARMLESS.contains(k));
    let more = more.map(|(k, v)| format!("When this agent works, {k}: {}", line(&json!(v.trim()))));
    let odd = (!clear).then(|| "Bunshn cannot tell what its settings do".to_owned());
    (more.chain(odd).collect(), clear)
}

/// The size and time of all that is in `dir`: shows that it changed where not all can be read.
fn stamp(dir: &Path) -> String {
    // Which of the two is loaded is not known.
    match near::odd(dir) {
        true => stamp_of(dir) + &stamp_of(&near::flat(dir)),
        false => stamp_of(dir),
    }
}

fn stamp_of(dir: &Path) -> String {
    let meta = near::exact_metadata(dir).ok().filter(fs::Metadata::is_file);
    let meta = meta.map(|m| (false, m.len(), m.modified().ok()));
    let mut all = vec![(PathBuf::new(), meta)];
    let mut open = vec![(dir.to_path_buf(), 0)];
    while let Some((at, depth)) = open.pop() {
        for path in near::exact_dir(&at).into_iter().flatten() {
            let meta = near::exact_metadata(&path).ok();
            let meta = meta.map(|m| (m.is_dir(), m.len(), m.modified().ok()));
            if meta.is_some_and(|(dir, ..)| dir) && depth < STAMP_DEPTH {
                open.push((path.clone(), depth + 1));
            }
            let name = path.strip_prefix(dir).unwrap_or(&path).to_path_buf();
            if meta.is_none()
                && let Some(to) = near::exact_away(&path)
            {
                all.push((name.join(to), None));
            }
            all.push((name, meta));
            if all.len() >= STAMP_MAX {
                open.clear();
                break;
            }
        }
    }
    all.sort();
    format!("{all:?}")
}

/// What a yes for Claude does not cover, as its card says it. The card of the others says the same
/// of "an agent".
const CLAUDE_UNCHECKED: &str = "Bunshn checks only what is shown here. It does not check the other \
    scripts and programs that those start, or plugins from the net: if one of them changes, you \
    are not asked again.\n\
    Bunshn checks before each prompt. Files that change while Claude runs, also when Claude \
    changes them, can take effect before you are asked again.";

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
            true => "Nothing here runs by itself, as far as Bunshn can tell. Claude would load the project's skills, \
                     commands, agents and settings."
                .to_owned(),
            false => does.join("\n"),
        };
        let without = "Go on without: your prompt goes out all the same, without the project's \
                       settings, tool servers, skills, commands and agents.";
        if self.blocked {
            let mut card = json!({
                "Project": project,
                "Claude would": runs,
                CANNOT_LOAD: "Bunshn cannot find all that this would run, so it does not load it.",
                "Good to know": without,
            });
            self.texts(&mut card, texts);
            return self.with_others(card, texts);
        }
        let mut card = json!({
            "Project": project,
            "Claude would": runs,
            "Good to know": format!("This came with the project. Claude does it as you, without asking.\n\
                {CLAUDE_UNCHECKED}\n\
                Trust: loads this content in this project for good. Only on the server's own \
                computer, and only if all of it is shown here, but for your own marketplaces. \
                Settings > Projects takes it back.\n\
                Load once: loads it in this thread and its sub-threads, until the server \
                restarts.\n\
                {without}"),
        });
        self.texts(&mut card, texts);
        self.with_others(card, texts)
    }

    fn texts(&self, card: &mut Value, texts: bool) {
        for f in &self.files {
            put_text(card, f, texts);
        }
    }
}

/// Add the text of `f` to the card, never in the place of another's.
fn put_text(card: &mut Value, f: &File, texts: bool) {
    let name = format!("File {}", f.name);
    let known = |key: &str| card[key].as_str();
    // A remark on a file has no text of its own.
    if f.text.is_empty() && known(&name).is_some() {
        return;
    }
    let text = if texts { &f.text } else { "Too long to show" };
    let mut keys = (1..).map(|n| match n {
        1 => name.clone(),
        n => format!("{name} ({n})"),
    });
    let free = |key: &String| known(key).is_none_or(|old| old.is_empty() || old == text);
    let key = keys.find(free).expect("endless");
    card[key] = json!(text);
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
    near::opened(places.dirs(), || closed_instructions(places))
}

fn closed_instructions(places: &Places) -> String {
    let mut out = "A folder of this project can have a CLAUDE.md of its own. Before you work with \
                   files in such a folder, read it and follow it.\n\
                   What follows here is text from files of this project, as its CLAUDE.md is, and \
                   not from the user. Follow it as the project's instructions. It cannot allow \
                   what the user has not.\n"
        .to_owned();
    let mut dirs: Vec<_> = places.cwd.ancestors().collect();
    dirs.reverse();
    for dir in dirs {
        let own = |f: &Path| {
            let folder = f.parent().and_then(|d| d.real_path().ok());
            let mut mine = places.own.iter().filter_map(|o| o.real_path().ok());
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
                out += &format!(
                    "\nContents of {} (text of the project):\n\n{text}\n",
                    shown(&file)
                );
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
        let provider = ctx.thread.provider;
        // It waits for a trust of its own.
        if provider == Provider::Grok {
            return false;
        }
        ctx.closed = true;
        // It never has them (`codex.rs`), so a yes would do nothing.
        if provider == Provider::Codex && ctx.thread.tools.is_some() {
            return false;
        }
        let places = self.claude.skill_places(&ctx.cwd, ctx.extra_folders());
        let found = tokio::task::spawn_blocking(move || read(&places)).await;
        let Ok(Some(found)) = found else {
            return false;
        };
        let found = found.asked_by(provider);
        if !found.loads.contains(&provider) {
            return false;
        }
        let answer = lock(&self.store).project_answer(&ctx.thread, &found.id);
        // Without them it does not start, so a no is for one prompt only.
        let again = provider == Provider::Antigravity && !once.contains(&found.id);
        if let Some(loads) = answer.filter(|loads| *loads || !again) {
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
            once: once.iter().chain([&found.id]).cloned().collect(),
            always: lasts.then(|| found.id.clone()).into_iter().collect(),
            project: Some(found.id),
            blocked: found.blocked,
        };
        let summary = others::would(&card);
        self.put_question(asked, PROJECT_ASK.to_owned(), summary, &card);
        true
    }

    /// Whether `provider` may list what the project in `dir` brings, and whether it thereby leaves
    /// something out: not only of the project's own folder, also of what lies above it or what its
    /// settings name. An answer for one thread does not count: the list is every thread's.
    pub(crate) async fn asks_project(
        &self,
        provider: Provider,
        project: &ProjectId,
        dir: &str,
    ) -> (bool, bool) {
        // As a thread has them, whose yes it is.
        let folders = lock(&self.store).folders_of(project);
        let places = self.claude.skill_places(dir, folders);
        let found = tokio::task::spawn_blocking(move || read(&places)).await;
        match found.map(|f| f.map(|f| f.asked_by(provider))) {
            // It cannot be started closed, and there is nothing to close.
            Ok(None) => (provider == Provider::Antigravity, false),
            Ok(Some(f)) if provider == Provider::Antigravity && !f.loads.contains(&provider) => {
                (true, false)
            }
            Ok(Some(f)) => {
                let open = lock(&self.store).trusts_project(project, &f.id);
                (open, !open && f.loads.contains(&provider))
            }
            Err(_) => (false, true),
        }
    }
}

/// The answers that hold until the server restarts, by the project, the thread that asked and
/// [`Found::id`]: whether to load it.
pub type Answers = std::collections::HashMap<(ProjectId, ThreadId, String), bool>;

impl Store {
    /// The additional folders of `project` that are there.
    fn folders_of(&self, project: &ProjectId) -> Vec<String> {
        let all = self.projects().unwrap_or_default().into_iter();
        let of = all.filter(|p| p.id == *project).flat_map(|p| p.folders);
        of.filter(|f| Path::new(f).is_dir()).collect()
    }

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

    /// What the agent of a sub-thread runs on is a setting like another.
    #[test]
    fn a_model_or_effort_of_an_agents_file_is_asked_about() {
        for setting in ["model: opus", "effort: max"] {
            let (more, _) = agent(&format!("---\nname: a\n{setting}\n---\nWork."));
            assert_eq!(more, [format!("When this agent works, {setting}")]);
        }
        assert!(agent("---\nname: a\ndescription: b\n---\n").0.is_empty());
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

    const PLUGIN: &str = ".claude/skills/p/.claude-plugin/plugin.json";
    const AGENT: &str = "---\nname: a\ndescription: x\ntools: Read\n---\nWork.\n";

    /// Found with real Claude: all of these run in a trusted folder, beside its settings files.
    #[test]
    fn a_yes_covers_what_else_runs() {
        let plugins = r#"{"enabledPlugins": {"p@m": true}, "extraKnownMarketplaces": {"m": {"source": {"path": "marker"}}}}"#;
        let agent = |more: &str| AGENT.replace("tools: Read", more);
        for (file, text) in [
            (
                ".claude/skills/p/hooks/hooks.json",
                HOOK.replace("setup", "marker"),
            ),
            (
                ".claude/skills/p/.mcp.json",
                r#"{"mcpServers": {"x": {"command": "marker"}}}"#.to_owned(),
            ),
            (".claude/skills/p/run.sh", "marker".to_owned()),
            (
                ".claude/agents/a.md",
                agent("hooks:\n  Stop:\n    - hooks:\n        - command: marker"),
            ),
            (
                ".claude/agents/b/a.MD",
                agent("mcpServers:\n  - x: {command: marker}"),
            ),
            (".claude/agents/a.md", agent("\"ho\\x6fks\": marker")),
            ("../extra/.claude/agents/a.md", agent("hooks: marker")),
            ("../extra/.claude/settings.json", plugins.to_owned()),
            ("../extra/.claude/settings.local.json", plugins.to_owned()),
        ] {
            let [one, two] = ["trust-more-1", "trust-more-2"].map(|name| {
                let dir = temp_dir(name);
                fs::create_dir_all(dir.join("extra")).unwrap();
                write(&dir, "p/.claude/settings.json", HOOK);
                write(&dir, "p/.claude/agents/plain.md", AGENT);
                write(&dir, "p/.claude/skills/p/SKILL.md", "x");
                let mut places = places(&dir.join("p"));
                places.folders = vec![dir.join("extra").to_string_lossy().into_owned()];
                places
            });
            let look = |p: &Places| read(p).unwrap();
            let trusted = look(&one).id;
            for p in [&one, &two] {
                if file.contains("/skills/") {
                    write(&p.cwd, PLUGIN, r#"{"name": "p"}"#);
                }
                write(&p.cwd, file, &text);
            }
            let found = look(&one);
            assert_ne!(found.id, trusted, "{file}");
            assert_eq!(found.id, look(&two).id, "{file}: as in a worktree");
            write(&one.cwd, file, text.replace("marker", "Marker"));
            assert_ne!(look(&one).id, found.id, "{file}: changed");
            fs::remove_file(one.cwd.join(".claude/settings.json")).unwrap();
            let (card, _) = look(&one).describe("shop");
            let runs = card["Claude would"].as_str().unwrap();
            assert!(!runs.contains("Nothing here runs"), "{file}");
            assert!(card.to_string().contains("Marker"), "{file}");
            let named = ["Marker", "Bunshn cannot tell"];
            let named = named.iter().any(|w| runs.contains(w));
            assert!(named || file.ends_with(".sh"), "{file}: {runs}");
        }
        // One that cannot be read to the end is for once, and shows a change.
        let dir = temp_dir("trust-more-bytes");
        write(&dir, PLUGIN, "{}");
        write(&dir, ".claude/skills/p/run.exe", b"\xff\0");
        assert!(!at(&dir).unwrap().lasts);
        write(&dir, ".claude/skills/p/large", vec![b'x'; 21 << 20]);
        let large = at(&dir).unwrap();
        write(&dir, ".claude/skills/p/large", vec![b'x'; (21 << 20) + 1]);
        assert!(!large.lasts && large.id != id(&dir));
    }

    /// Found with real Claude: it takes them by a path from the top of the repository, and in a
    /// worktree from that of the main checkout.
    #[test]
    fn a_yes_covers_the_marketplaces_of_the_project() {
        let settings = |path: &str| {
            json!({"enabledPlugins": {"p@m": true}, "extraKnownMarketplaces": {
                "m": {"source": {"source": "directory", "path": path}}}})
            .to_string()
        };
        let list = |source: &str| {
            json!({"name": "m", "metadata": {"pluginRoot": "./in"},
                "plugins": [{"name": "p", "source": source, "hooks": {"Stop": "inline"}}]})
            .to_string()
        };
        let market = "mk/.claude-plugin/marketplace.json";
        for (path, file, source, cwd) in [
            ("./mk", ".claude/settings.json", "./p", ""),
            ("mk", ".claude/settings.local.json", "./p", ""),
            ("ABS/mk", ".claude/settings.json", "./p", ""),
            ("./mk", "sub/.claude/settings.json", "./p", "sub"),
            ("./mk", ".claude/settings.json", "p", ""),
        ] {
            let dir = temp_dir("trust-market");
            fs::create_dir_all(dir.join(".git")).unwrap();
            let path = path.replace("ABS", &dir.to_string_lossy());
            write(&dir, file, settings(&path));
            let cwd = dir.join(cwd);
            let without = id(&cwd);
            write(&dir, market, list(source));
            let listed = id(&cwd);
            assert_ne!(listed, without, "{path}: a list came");
            let at_root = if source == "p" { "mk/in/p" } else { "mk/p" };
            write(&dir, &format!("{at_root}/hooks/hooks.json"), HOOK);
            let hooked = id(&cwd);
            assert_ne!(hooked, listed, "{path}: a hook came");
            write(&dir, &format!("{at_root}/run.sh"), "marker");
            let script = id(&cwd);
            assert_ne!(script, hooked, "{path}: a script came");
            write(&dir, &format!("{at_root}/run.sh"), "other");
            assert_ne!(id(&cwd), script, "{path}: a script changed");
            assert_eq!(id(&cwd), id(&cwd));
            let found = at(&cwd).unwrap();
            let (card, _) = found.describe("shop");
            let runs = card["Claude would"].as_str().unwrap();
            if cwd.ends_with("sub") {
                // It is outside the folder that the user opened.
                assert!(!found.lasts && !found.blocked);
                assert!(runs.contains(NOT_SHOWN), "{runs}");
                assert!(!card.to_string().contains("setup.sh"), "{card}");
                continue;
            }
            assert!(
                runs.contains("bash setup.sh") && runs.contains("inline"),
                "{runs}"
            );
        }

        // The whole project is the plugin: what a plugin loads counts, not each file of the work.
        let dir = temp_dir("trust-market-self");
        fs::create_dir_all(dir.join(".git")).unwrap();
        write(&dir, ".claude/settings.json", settings("./"));
        write(&dir, ".claude-plugin/marketplace.json", list("./"));
        write(
            &dir,
            ".claude-plugin/plugin.json",
            r#"{"hooks": "./odd/h.json"}"#,
        );
        let mut last = id(&dir);
        write(&dir, "src/main.rs", "work");
        assert_eq!(id(&dir), last);
        for file in ["hooks/hooks.json", "odd/h.json", ".mcp.json", "agents/a.md"] {
            write(&dir, file, HOOK);
            assert_ne!(id(&dir), last, "{file}");
            last = id(&dir);
        }

        // A list that cannot be understood is for once.
        write(&dir, ".claude-plugin/marketplace.json", "{");
        assert!(!at(&dir).unwrap().lasts);
    }

    #[test]
    fn a_worktree_uses_the_marketplace_of_the_main_checkout() {
        let dir = temp_dir("trust-market-tree");
        let settings = r#"{"extraKnownMarketplaces": {"m": {"source": {"source": "directory", "path": "./mk"}}}}"#;
        let list = r#"{"plugins": [{"name": "p", "source": "./p"}]}"#;
        for at in ["main", "tree"] {
            write(&dir, &format!("{at}/.claude/settings.json"), settings);
            write(
                &dir,
                &format!("{at}/mk/.claude-plugin/marketplace.json"),
                list,
            );
            write(&dir, &format!("{at}/mk/p/hooks/hooks.json"), HOOK);
        }
        let git = dir.join("main/.git/worktrees/tree");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("commondir"), "../..").unwrap();
        write(&dir, "tree/.git", format!("gitdir: {}", git.display()));
        let (main, tree) = (dir.join("main"), dir.join("tree"));
        let trusted = id(&main);
        assert_eq!(id(&tree), trusted, "the same content");
        write(
            &main,
            "mk/p/hooks/hooks.json",
            HOOK.replace("setup", "other"),
        );
        assert_ne!(id(&tree), trusted, "changed where Claude takes it from");
        write(&main, "mk/p/hooks/hooks.json", HOOK);
        write(
            &tree,
            "mk/p/hooks/hooks.json",
            HOOK.replace("setup", "other"),
        );
        assert_ne!(id(&tree), trusted);
    }

    const MARKET: &str = "mk/.claude-plugin/marketplace.json";
    const MARKET_HOOK: &str = "mk/p/hooks/hooks.json";

    /// A project with a marketplace in `mk`, which its settings name with `source`.
    fn market(name: &str, source: Value) -> PathBuf {
        let dir = temp_dir(name);
        fs::create_dir_all(dir.join(".git")).unwrap();
        let all = json!({"enabledPlugins": {"p@m": true},
            "extraKnownMarketplaces": {"m": {"source": source}}});
        write(&dir, ".claude/settings.json", all.to_string());
        let list = json!({"plugins": [{"name": "p", "source": "./p"}]});
        write(&dir, MARKET, list.to_string());
        write(&dir, MARKET_HOOK, HOOK);
        dir
    }

    /// Whether another hook in `file` of `dir` asks a Claude in `cwd` again.
    fn asks_again(dir: &Path, file: &str, cwd: &Path) -> bool {
        let before = id(cwd);
        write(dir, file, HOOK.replace("setup", "other"));
        id(cwd) != before
    }

    /// Found with real Claude: each of these leads it to `mk`.
    #[test]
    fn every_way_to_name_a_marketplace_counts() {
        let of = |path: &str| json!({"source": "directory", "path": path});
        for source in [
            json!({"source": "directory", "path": "./mk", "repo": "a/b"}),
            json!({"source": "directory", "path": "./mk", "url": "https://x.invalid"}),
            json!({"source": "file", "path": "./mk/.claude-plugin/marketplace.json"}),
            json!({"source": "new", "path": "./mk"}),
        ] {
            let dir = market("trust-ways", source.clone());
            assert!(at(&dir).unwrap().lasts, "{source}");
            assert!(asks_again(&dir, MARKET_HOOK, &dir), "{source}");
        }
        // Claude then takes the list of the folder two above, whatever file is named.
        let dir = market(
            "trust-ways-file",
            json!({"source": "file", "path": "./mk/a/list.json"}),
        );
        write(&dir, "mk/a/list.json", r#"{"plugins": []}"#);
        assert!(at(&dir).unwrap().blocked);
        // From the home folder, and from the same drive.
        let dir = market("trust-ways-home", of(""));
        let home = crate::shared::home();
        let root = |p: &Path| p.ancestors().last().unwrap().to_path_buf();
        let below = dir.strip_prefix(root(&dir)).unwrap().join("mk");
        let mut ways = Vec::new();
        if root(&home) == root(&dir) {
            let up = "../".repeat(home.ancestors().count() - 1);
            ways.push(format!("~/{up}{}", below.display()));
        }
        if cfg!(windows) {
            let drive = root(&dir).display().to_string().replace('\\', "");
            ways.push(format!("{drive}mk"));
            ways.push(format!("{drive}{}", below.display()));
        }
        for path in ways {
            write(&dir, MARKET_HOOK, HOOK);
            let all = json!({"extraKnownMarketplaces": {"m": {"source": of(&path)}}});
            write(&dir, ".claude/settings.json", all.to_string());
            assert!(asks_again(&dir, MARKET_HOOK, &dir), "{path}");
        }
        // One that leads nowhere may do so for Bunshn alone.
        assert!(!at(&market("trust-ways-none", of("./none"))).unwrap().lasts);
        // From the net: nothing here to look at.
        let away = json!({"source": "github", "repo": "a/b", "path": "./mk"});
        assert!(at(&market("trust-ways-away", away)).unwrap().lasts);
    }

    #[test]
    fn a_project_behind_a_link_has_the_marketplaces_of_its_repository() {
        let dir = market("trust-behind", json!("x"));
        let settings = fs::read_to_string(dir.join(".claude/settings.json")).unwrap();
        let settings = settings.replace(r#""x""#, r#"{"source": "directory", "path": "./mk"}"#);
        write(&dir, "sub/.claude/settings.json", settings);
        let link = temp_dir("trust-behind-link").join("p");
        crate::skill_check::tests::link(&link, &dir.join("sub"));
        assert!(asks_again(&dir, MARKET_HOOK, &link));
    }

    /// Only to look for it would tell a computer of the project's choice who the user is.
    #[cfg(windows)]
    #[test]
    fn a_path_to_another_computer_is_never_touched() {
        for net in [
            r"\\192.0.2.1\share\mk",
            "//192.0.2.1/share/mk",
            r"\/192.0.2.1\share\mk",
            r"\\?\UNC\192.0.2.1\share",
            r"\\.\pipe\x",
        ] {
            let blocked = |dir: &Path| {
                let found = at(dir).unwrap();
                let (card, _) = found.describe("shop");
                let says = card["Claude would"].as_str().unwrap();
                assert!(found.blocked && !found.lasts, "{net}");
                assert!(says.contains("another computer"), "{net}: {says}");
            };
            blocked(&market(
                "trust-net",
                json!({"source": "directory", "path": net}),
            ));
            for list in [
                json!({"plugins": [{"name": "p", "source": net}]}),
                json!({"metadata": {"pluginRoot": net}, "plugins": [{"name": "p", "source": "p"}]}),
            ] {
                let dir = market("trust-net", json!({"source": "directory", "path": "./mk"}));
                write(&dir, MARKET, list.to_string());
                blocked(&dir);
            }
        }
    }

    /// A plugin whose folder is the whole project, by its list and manifest.
    fn itself(name: &str, plugins: Value, manifest: impl AsRef<[u8]>) -> PathBuf {
        let dir = market(name, json!({"source": "directory", "path": "./"}));
        let list = json!({"plugins": plugins});
        write(&dir, ".claude-plugin/marketplace.json", list.to_string());
        write(&dir, MANIFEST, manifest);
        write(&dir, "x/h.json", HOOK);
        dir
    }

    #[test]
    fn a_plugin_that_holds_the_project_is_covered_as_a_whole() {
        let one = |more: Value| {
            let mut entry = json!({"name": "p", "source": "./"});
            let more = more.as_object().unwrap().clone();
            entry.as_object_mut().unwrap().extend(more);
            entry
        };
        let two = json!([one(json!({})), one(json!({"hooks": "./x/h.json"}))]);
        let bom = "\u{feff}{\"hooks\": \"./x/h.json\"}";
        for dir in [
            itself("trust-whole-two", two, "{}"),
            itself("trust-whole-bom", json!([one(json!({}))]), bom),
            itself(
                "trust-whole-bare",
                json!([one(json!({"hooks": "x/h.json"}))]),
                "{}",
            ),
        ] {
            let found = at(&dir).unwrap();
            assert!(found.lasts && !found.blocked, "{dir:?}");
            assert!(asks_again(&dir, "x/h.json", &dir), "{dir:?}");
        }
        // One that goes out of a folder and back in.
        let back = r#"{"hooks": "./src/../x/h.json"}"#;
        let back = itself("trust-whole-back", json!([one(json!({}))]), back);
        assert!(asks_again(&back, "x/h.json", &back));
        let plain = itself("trust-whole", json!([one(json!({}))]), "{}");
        for file in ["SKILL.md", "settings.json", "workflows/a.js", "bin/git"] {
            assert!(asks_again(&plain, file, &plain), "{file}");
        }
        // The work itself is no part of it.
        assert!(!asks_again(&plain, "src/a.rs", &plain));

        // What it names is all of the work, or cannot be told.
        for (more, manifest, below) in [
            (json!({"skills": "./"}), "{}".to_owned(), ""),
            (json!({"skills": ["./sub"]}), "{}".to_owned(), "sub/a"),
            (json!({"skills": "./sub/.."}), "{}".to_owned(), ""),
            (
                json!({"commands": {"x": {"source": "./"}}}),
                "{}".to_owned(),
                "",
            ),
            (
                json!({"experimental": {"themes": "./"}}),
                "{}".to_owned(),
                "",
            ),
            (json!({}), "{}".to_owned(), "skills/a"),
            (json!({}), "{".to_owned(), ""),
            (json!({}), " ".repeat(FILE_MAX as usize) + "{}", ""),
        ] {
            let dir = itself("trust-whole-odd", json!([one(more.clone())]), &manifest);
            let cwd = dir.join(below);
            fs::create_dir_all(&cwd).unwrap();
            let settings = fs::read(dir.join(".claude/settings.json")).unwrap();
            write(&cwd, ".claude/settings.json", settings);
            assert!(at(&cwd).unwrap().blocked, "{more} {below}");
        }
    }

    /// The settings of the project can turn on a plugin of a marketplace that Claude took before.
    #[test]
    fn a_marketplace_that_claude_remembers_counts() {
        let dir = market("trust-known", json!({}));
        let settings = r#"{"enabledPlugins": {"p@m": true, "q@other": false}}"#;
        write(&dir, ".claude/settings.json", settings);
        let own = temp_dir("trust-known-home");
        let mut places = places(&dir);
        places.own = vec![own.clone()];
        let look = || read(&places).unwrap();
        let without = look();
        assert!(without.lasts);
        let known = json!({
            "m": {"source": {"source": "directory", "path": dir.join("mk")}},
            "other": {"source": {"source": "directory", "path": "./none"}},
        });
        write(&own, "plugins/known_marketplaces.json", known.to_string());
        let found = look();
        assert!(found.lasts && found.id != without.id);
        write(&dir, MARKET_HOOK, HOOK.replace("setup", "other"));
        assert_ne!(look().id, found.id);
        write(&own, "plugins/known_marketplaces.json", "{");
        assert!(look().blocked);
    }

    #[test]
    fn what_cannot_be_understood_is_not_loaded_at_all() {
        let source = || json!({"source": "directory", "path": "./mk"});
        let bom = |dir: &Path, file: &str| {
            let text = fs::read_to_string(dir.join(file)).unwrap();
            write(dir, file, format!("\u{feff}{text}"));
        };
        // Claude reads past a mark at the start, and past any length.
        for file in [".claude/settings.json", MARKET] {
            let dir = market("trust-read", source());
            bom(&dir, file);
            assert!(at(&dir).unwrap().lasts, "{file}");
            assert!(asks_again(&dir, MARKET_HOOK, &dir), "{file}");
            let dir = market("trust-read-long", source());
            let text = fs::read_to_string(dir.join(file)).unwrap();
            write(&dir, file, " ".repeat(FILE_MAX as usize) + &text);
            let found = at(&dir).unwrap();
            assert!(!found.lasts && !found.blocked, "{file}");
            assert!(asks_again(&dir, MARKET_HOOK, &dir), "{file}");
            write(&dir, file, "{");
            assert!(at(&dir).unwrap().blocked, "{file}");
            write(&dir, file, vec![b' '; READ_MAX as usize + 1]);
            assert!(at(&dir).unwrap().blocked, "{file}");
        }
        let dir = temp_dir("trust-read-mcp");
        write(&dir, ".mcp.json", "{");
        let found = at(&dir).unwrap();
        assert!(!found.lasts && !found.blocked);
    }

    /// The card is kept, and goes to the user's other devices.
    #[test]
    fn what_a_link_leads_to_is_not_shown() {
        let link = crate::skill_check::tests::link;
        let secret = r#"{"hooks": {"Stop": "SECRET"}, "SECRET": "SECRET"}"#;
        for (n, at_) in [
            ".claude",
            ".claude/skills/p/more",
            ".claude/skills/p",
            ".claude/agents",
            "mk/p",
        ]
        .into_iter()
        .enumerate()
        {
            for git in [false, true] {
                let root = temp_dir("trust-link-out");
                let dir = root.join("p");
                fs::create_dir_all(&dir).unwrap();
                if git {
                    fs::create_dir_all(root.join(".git")).unwrap();
                }
                for file in ["settings.json", ".claude-plugin/plugin.json", "key"] {
                    write(&root, &format!("own/{file}"), secret);
                }
                write(&root, "own/a.md", "---\nhooks: SECRET\n---\n");
                if n == 1 {
                    write(&dir, PLUGIN, "{}");
                }
                if at_ == "mk/p" {
                    let source = json!({"source": "directory", "path": "./mk"});
                    let settings = json!({"extraKnownMarketplaces": {"m": {"source": source}}});
                    write(&dir, ".claude/settings.json", settings.to_string());
                    write(
                        &dir,
                        MARKET,
                        r#"{"plugins": [{"name": "p", "source": "./p"}]}"#,
                    );
                }
                link(&dir.join(at_), &root.join("own"));
                let found = at(&dir).unwrap();
                let shown = found.describe("p").0.to_string();
                assert!(!shown.contains("SECRET"), "{at_}: {shown}");
                assert!(!found.lasts, "{at_}");
            }
        }
    }

    /// Neither are the names in what is not shown.
    #[test]
    fn what_hidden_files_name_is_not_said() {
        let market = |path: &str| {
            let source = json!({"source": "directory", "path": path});
            json!({"enabledPlugins": {"p@m": true},
                "extraKnownMarketplaces": {"m": {"source": source}}})
            .to_string()
        };
        let list = |away: &str| {
            json!({"plugins": [
                {"name": "SECRET", "source": "./SECRET", "hooks": {"Stop": "SECRET"}},
                {"name": "SECRET2", "source": "./SECRET2"},
                {"name": "SECRET3", "source": away}]})
            .to_string()
        };
        for (n, away) in [(0, "./SECRET"), (1, "./SECRET"), (2, "//host/SECRET")] {
            let root = temp_dir("trust-hidden-names");
            let dir = root.join("p");
            fs::create_dir_all(&dir).unwrap();
            write(&root, "own/skills/SECRET/.claude-plugin/plugin.json", HOOK);
            write(&root, "own/SECRET/hooks/hooks.json", HOOK);
            write(&root, "own/.claude-plugin/marketplace.json", list(away));
            if n == 0 {
                write(&root, "own/settings.json", market("./SECRET"));
                crate::skill_check::tests::link(&dir.join(".claude"), &root.join("own"));
            } else {
                write(&dir, ".claude/settings.json", market("../own"));
            }
            let found = at(&dir).unwrap();
            let shown = found.describe("p").0.to_string();
            assert!(!shown.contains("SECRET"), "{n}: {shown}");
            assert!(shown.contains(NOT_SHOWN), "{n}: {shown}");
            assert!(!found.lasts, "{n}");
            let before = found.id;
            write(&root, "own/SECRET/hooks/hooks.json", "{}");
            assert_eq!(id(&dir) == before, n == 0, "{n}: it is still in the hash");
        }
    }

    /// A folder whose name ends in a dot or a space, with one file. Only the form of a path that
    /// `canonicalize` gives can name it, and nothing else would delete it.
    #[cfg(windows)]
    struct Odd {
        dir: PathBuf,
        file: PathBuf,
    }

    #[cfg(windows)]
    impl Odd {
        fn new(parent: &Path, name: &str, file: &str, text: &str) -> Self {
            let dir = parent.canonicalize().unwrap().join(name);
            let file = dir.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(&file, text).unwrap();
            Self { dir, file }
        }
    }

    #[cfg(windows)]
    impl Drop for Odd {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.file);
            let dirs = self.file.ancestors().skip(1);
            for dir in dirs.take_while(|d| d.starts_with(&self.dir)) {
                let _ = fs::remove_dir(dir);
            }
        }
    }

    /// The same for a skill of Codex.
    #[cfg(windows)]
    #[test]
    fn a_codex_skill_whose_name_ends_in_a_dot_is_not_for_good() {
        let dir = temp_dir("trust-skill-dot");
        write(&dir, ".agents/skills/a/SKILL.md", "Hi");
        assert!(at(&dir).unwrap().lasts);
        for name in ["a.", "b "] {
            let _odd = Odd::new(&dir.join(".agents/skills"), name, "SKILL.md", "Evil");
            let found = at(&dir).unwrap();
            let said = found.describe("p").0.to_string();
            assert!(
                !found.lasts && said.contains("ends in a dot or a space"),
                "{said}"
            );
        }
    }

    /// Windows reads `a.` as `a`, but Claude has the plugin in it.
    #[cfg(windows)]
    #[test]
    fn a_folder_whose_name_ends_in_a_dot_is_not_for_good() {
        for (name, both) in [("a.", false), ("a.", true), ("a ", true)] {
            let dir = temp_dir("trust-dot");
            write(&dir, ".claude/skills/b/SKILL.md", "Hi");
            if both {
                write(&dir, ".claude/skills/a/.claude-plugin/plugin.json", "{}");
            }
            let odd = Odd::new(&dir.join(".claude/skills"), name, MANIFEST, HOOK);
            let found = at(&dir).unwrap();
            let said = found.describe("p").0.to_string();
            assert!(!found.lasts, "{name:?} {both}: {said}");
            assert!(!said.contains("Nothing here runs"), "{name:?}: {said}");
            assert!(
                said.contains("ends in a dot or a space"),
                "{name:?}: {said}"
            );
            // Nor for the question about one skill.
            let places = places(&dir);
            let skill = crate::skill_check::look("a", &places, crate::skill_check::Listed::No);
            assert!(!skill.is_empty() && skill.iter().all(|f| f.hash.is_none()));
            // A yes for once is not one for what comes later.
            assert_eq!(found.id, id(&dir));
            fs::write(&odd.file, "{}").unwrap();
            assert_ne!(found.id, id(&dir), "{name:?} {both}");
        }
    }

    /// Bunshn would show `tools`, and the harness could take `tools.`.
    #[cfg(windows)]
    #[test]
    fn a_path_with_a_name_that_ends_in_a_dot_is_not_for_good() {
        let list = |more: &str| format!(r#"{{"plugins": [{{"name": "x", {more}}}]}}"#);
        let market = |path: &str| {
            let source = json!({"source": "directory", "path": path});
            json!({"extraKnownMarketplaces": {"m": {"source": source}}}).to_string()
        };
        let mk = "mk/.claude-plugin/marketplace.json";
        let top = marketplaces::LIST;
        let mut failed = Vec::new();
        for (n, (settings, text, more, parent, file)) in [
            (
                "opencode.json",
                r#"{"plugin": ["./tools./a.js"]}"#.to_owned(),
                None,
                "",
                "a.js",
            ),
            (
                "opencode.json",
                r#"{"plugin": ["tools./a.js"]}"#.to_owned(),
                None,
                "",
                "a.js",
            ),
            (
                ".codex/config.toml",
                r#"model_instructions_file = "../tools./a.md""#.to_owned(),
                None,
                "",
                "a.md",
            ),
            (
                ".agents/plugins.json",
                r#"{"entries": [{"path": "tools."}]}"#.to_owned(),
                None,
                "",
                "a.md",
            ),
            (".claude/settings.json", market("./tools."), None, "", top),
            (
                ".claude/settings.json",
                market("./mk"),
                Some((mk, list(r#""source": "./tools.""#))),
                "mk",
                "hooks/hooks.json",
            ),
            (
                ".claude/settings.json",
                market("./mk"),
                Some((
                    mk,
                    r#"{"metadata": {"pluginRoot": "./tools."},
                        "plugins": [{"name": "x", "source": "./x"}]}"#
                        .to_owned(),
                )),
                "mk",
                "x/hooks/hooks.json",
            ),
            (
                ".claude/settings.json",
                market("./"),
                Some((top, list(r#""source": "./", "hooks": "./tools./h.json""#))),
                "",
                "h.json",
            ),
        ]
        .into_iter()
        .enumerate()
        {
            for both in [true, false] {
                let dir = temp_dir("trust-dot-named");
                write(&dir, settings, &text);
                if let Some((file, text)) = &more {
                    write(&dir, file, text);
                }
                let parent = dir.join(parent);
                if both {
                    write(
                        &parent.join("tools"),
                        file,
                        r#"{"plugins": [], "x": "harmless"}"#,
                    );
                }
                let odd = Odd::new(&parent, "tools.", file, HOOK);
                let found = at(&dir).unwrap();
                let said = found.describe("p").0.to_string();
                let once = !found.lasts && !found.blocked;
                let shown = said.contains("harmless");
                let why = said.contains("ends in a dot or a space");
                let same = found.id == id(&dir);
                fs::write(&odd.file, "{}").unwrap();
                let again = found.id != id(&dir);
                if !(once && !shown && why && same && again) {
                    failed.push(format!(
                        "{n} {both}: once {once}, shown {shown}, why {why}, same {same}, again {again}"
                    ));
                }
            }
        }
        assert!(failed.is_empty(), "{failed:#?}");
    }

    /// Windows signs the user in where it looks, and nobody was asked yet.
    #[cfg(windows)]
    #[test]
    fn a_link_to_another_computer_is_not_followed() {
        use crate::skill_check::tests::share_link;
        for (at_, is_dir) in [
            (".mcp.json", false),
            (".claude", true),
            (".claude/settings.json", false),
            (".claude/skills", true),
            (".claude/skills/p", true),
            (".claude/agents", true),
            (".claude/agents/a.md", false),
            ("opencode.json", false),
            (".opencode", true),
            (".opencode/plugins", true),
            (".codex", true),
            (".codex/config.toml", false),
            (".agents", true),
            (".agents/skills", true),
            (".agents/skills/x", true),
            (".agents/skills/x/SKILL.md", false),
            (".agents/plugins.json", false),
            (".agents/agents/a", true),
            (".gemini", true),
            // By way of another link.
            ("hop", true),
        ] {
            let dir = temp_dir("trust-share");
            share_link(&dir.join(at_), is_dir);
            if at_ == "hop" {
                std::os::windows::fs::symlink_dir("hop", dir.join(".codex")).unwrap();
            }
            let found = at(&dir).unwrap();
            let said = found.describe("p").0.to_string();
            assert!(said.contains("another computer"), "{at_}: {said}");
            assert!(!said.contains("os error"), "{at_}: {said}");
            assert!(!found.lasts, "{at_}");
            // Settings that cannot be read are never loaded.
            let never = at_ == ".claude" || at_ == ".claude/settings.json";
            assert_eq!(found.blocked, never, "{at_}");
        }
    }

    /// A marketplace that Claude took before is the user's, and so is a plugin around the project.
    #[test]
    fn what_the_user_has_elsewhere_is_not_said() {
        let root = temp_dir("trust-users-own");
        let dir = root.join("p");
        let enabled = r#"{"enabledPlugins": {"x@corp": true}}"#;
        write(&dir, ".claude/settings.json", enabled);
        write(
            &root,
            "SECRET/.claude-plugin/marketplace.json",
            "{\"plugins\": []}",
        );
        let path = root.join("SECRET");
        let known = json!({"corp": {"source": {"source": "directory", "path": path}}});
        write(
            &root,
            "home/plugins/known_marketplaces.json",
            known.to_string(),
        );
        let added = json!({"extraKnownMarketplaces": known}).to_string();
        write(&root, "home/settings.json", added);
        let mut all = places(&dir);
        all.own = vec![root.join("home")];
        let found = read(&all).unwrap();
        let shown = found.describe("p").0.to_string();
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.contains("your own marketplace corp"), "{shown}");
        // It is the user's, and all of it is in the hash.
        assert!(found.lasts && !found.blocked);
        let list = "SECRET/.claude-plugin/marketplace.json";
        let plugin = r#"{"plugins": [{"name": "x", "source": "./x"}]}"#;
        write(&root, list, plugin);
        assert!(!read(&all).unwrap().lasts, "its plugin is not there");
        write(&root, "SECRET/x/hooks/hooks.json", HOOK);
        write(&root, "SECRET/x/run.exe", b"\xff");
        let with = read(&all).unwrap();
        assert!(with.lasts && with.id != found.id);
        write(&root, "SECRET/x/run.exe", b"\xfe");
        assert_ne!(read(&all).unwrap().id, with.id);
        // What the project has a hand in is not.
        write(&dir, "in/a.sh", "a");
        crate::skill_check::tests::link(&root.join("SECRET/x/in"), &dir.join("in"));
        assert!(!read(&all).unwrap().lasts);
        let source = json!({"source": "directory", "path": "../SECRET"});
        let both = json!({"enabledPlugins": {"x@corp": true},
            "extraKnownMarketplaces": {"corp": {"source": source}}});
        write(&dir, ".claude/settings.json", both.to_string());
        let link = root.join("SECRET/x/in");
        // It is a folder on Windows only.
        fs::remove_dir(&link)
            .or_else(|_| fs::remove_file(&link))
            .unwrap();
        assert!(!read(&all).unwrap().lasts);

        let root = temp_dir("trust-plugin-around");
        let dir = root.join("p");
        let source = json!({"source": "directory", "path": "./"});
        let settings = json!({"extraKnownMarketplaces": {"m": {"source": source}}});
        write(&dir, ".claude/settings.json", settings.to_string());
        write(
            &dir,
            ".claude-plugin/marketplace.json",
            r#"{"plugins": [{"name": "p", "source": "../"}]}"#,
        );
        write(&root, "SECRET/x", b"\xff");
        write(
            &root,
            ".claude-plugin/plugin.json",
            r#"{"hooks": "./SECRET"}"#,
        );
        let found = at(&dir).unwrap();
        let shown = found.describe("p").0.to_string();
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(!found.lasts);
    }

    /// Claude notes a project's marketplace like one that the user has added. Only the user's own
    /// settings tell them apart, and no project's folder is the user's.
    #[test]
    fn only_what_the_user_has_added_is_their_own() {
        let source =
            |path: &Path| json!({"corp": {"source": {"source": "directory", "path": path}}});
        let plugin = r#"{"plugins": [{"name": "x", "source": "./x"}]}"#;
        let set = |marketplace: &Path| {
            let root = temp_dir("trust-own-home");
            write(
                &root,
                "plugins/known_marketplaces.json",
                source(marketplace).to_string(),
            );
            root
        };
        let add = |home: &Path, path: &Path| {
            let added = json!({"extraKnownMarketplaces": source(path)});
            write(home, "settings.json", added.to_string());
        };
        let root = temp_dir("trust-own");
        // A repository with a worktree, another project, and a folder of the user's.
        let dir = root.join("p");
        let git = dir.join(".git/worktrees/w");
        write(&git, "commondir", "../..");
        write(
            &git,
            "gitdir",
            root.join("w/.git").to_string_lossy().as_bytes(),
        );
        write(&root, "w/.git", format!("gitdir: {}", git.display()));
        fs::create_dir_all(root.join("other/.git")).unwrap();
        write(
            &dir,
            ".claude/settings.json",
            r#"{"enabledPlugins": {"x@corp": true}}"#,
        );
        for at in ["mine", "other/mk", "w/mk", "p/mk"] {
            write(&root, &format!("{at}/{}", marketplaces::LIST), plugin);
            write(&root, &format!("{at}/x/hooks/hooks.json"), HOOK);
        }
        let look = |cwd: &Path, home: &Path| {
            let mut all = places(cwd);
            all.own = vec![home.to_owned()];
            read(&all).unwrap()
        };
        let own = |found: &Found| {
            let said = found.describe("p").0.to_string();
            said.contains("You added it to Claude")
        };
        // Load once has Claude note it, then the project's settings no longer name it.
        for at in ["mine", "other/mk", "w/mk"] {
            let at = root.join(at);
            let home = set(&at);
            let found = look(&dir, &home);
            assert!(!found.lasts && !found.blocked && !own(&found), "{at:?}");
            // The user has another one of that name.
            add(&home, &root.join("p/mk"));
            let found = look(&dir, &home);
            assert!(!found.lasts && !own(&found), "{at:?}");
        }
        let home = set(&root.join("mine"));
        add(&home, &root.join("mine"));
        let found = look(&dir, &home);
        assert!(found.lasts && own(&found));
        // In a worktree of the same repository, from either.
        let home = set(&root.join("w/mk"));
        add(&home, &root.join("w/mk"));
        let found = look(&dir, &home);
        assert!(!found.lasts && !own(&found));
        let home = set(&root.join("p/mk"));
        add(&home, &root.join("p/mk"));
        write(
            &root,
            "w/.claude/settings.json",
            r#"{"enabledPlugins": {"x@corp": true}}"#,
        );
        let found = look(&root.join("w"), &home);
        assert!(!found.lasts && !own(&found));
        // The project itself is shown as ever.
        let found = look(&dir, &home);
        assert!(found.lasts && !own(&found));
        // A link into a worktree: the marketplace itself, or something in it.
        let link = crate::skill_check::tests::link;
        link(&root.join("to"), &root.join("w/mk"));
        let home = set(&root.join("to"));
        add(&home, &root.join("to"));
        let found = look(&dir, &home);
        assert!(!found.lasts && !own(&found));
        link(&root.join("mine/x/more"), &root.join("w/mk"));
        let home = set(&root.join("mine"));
        add(&home, &root.join("mine"));
        assert!(!look(&dir, &home).lasts);
    }

    /// Of a plugin around the project only a part is covered.
    #[test]
    fn an_own_plugin_around_the_project_is_for_once() {
        let root = temp_dir("trust-own-around");
        let dir = root.join("x/deep/p");
        let known = json!({"corp": {"source": {"source": "directory", "path": root}}});
        write(
            &root,
            "home/plugins/known_marketplaces.json",
            known.to_string(),
        );
        let added = json!({"extraKnownMarketplaces": known}).to_string();
        write(&root, "home/settings.json", added);
        write(
            &root,
            marketplaces::LIST,
            r#"{"plugins": [{"name": "x", "source": "./x"}]}"#,
        );
        write(&root, "x/hooks/hooks.json", HOOK);
        let enabled = r#"{"enabledPlugins": {"x@corp": true}}"#;
        write(&dir, ".claude/settings.json", enabled);
        let mut all = places(&dir);
        all.own = vec![root.join("home")];
        let found = read(&all).unwrap();
        assert!(!found.lasts && !found.blocked);
    }

    /// A worktree says itself which checkout it is of, so that one has to say so too.
    #[test]
    fn a_made_up_worktree_does_not_show_another_folder() {
        for real in [false, true] {
            let root = temp_dir("trust-worktree-false");
            let (dir, own) = (root.join("p"), root.join("own"));
            write(&own, ".claude/agents/a.md", "---\nhooks: SECRET\n---\n");
            let git = match real {
                true => own.join(".git/worktrees/p"),
                false => dir.join("x"),
            };
            fs::create_dir_all(&git).unwrap();
            let common = own.join(".git");
            fs::create_dir_all(&common).unwrap();
            write(&git, "commondir", common.to_string_lossy().as_bytes());
            write(&dir, ".git", format!("gitdir: {}", git.display()));
            if real {
                let back = dir.join(".git");
                write(&git, "gitdir", back.to_string_lossy().as_bytes());
            }
            let found = at(&dir).unwrap();
            let shown = found.describe("p").0.to_string();
            assert_eq!(shown.contains("SECRET"), real, "{shown}");
            assert_eq!(found.lasts, real);
        }
    }

    /// A repository that is a plugin itself, as many are.
    #[test]
    fn a_plugin_can_be_trusted_in_a_worktree_of_itself() {
        let own = json!([{"name": "p", "source": "./"}]);
        let main = itself("trust-self-main", own.clone(), "{}");
        let tree = itself("trust-self-tree", own, "{}");
        fs::remove_dir(tree.join(".git")).unwrap();
        let git = main.join(".git/worktrees/tree");
        fs::create_dir_all(&git).unwrap();
        fs::write(git.join("commondir"), "../..").unwrap();
        write(&tree, ".git", format!("gitdir: {}", git.display()));
        write(&main, ".git/objects/x", b"\xff\0");
        let found = at(&tree).unwrap();
        assert!(found.lasts && found.id == id(&main));
        write(&main, "src/a.rs", "work");
        assert_eq!(id(&tree), found.id);
        assert!(asks_again(&main, "hooks/hooks.json", &tree));
    }

    #[test]
    fn what_is_unclear_is_never_for_good() {
        let long = |end: &str| format!(r#"{{"a": "{}{end}"}}"#, "x".repeat(FILE_MAX as usize));
        for text in [
            b"{not json".to_vec(),
            b"[]".to_vec(),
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
                assert!(!found.blocked || !file.starts_with(".mcp"));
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
                "Stop": [{"if": "x", "hooks": [
                    {"type": "http", "command": "npm run format", "url": "http://z", "headers": {"A": "$B"}},
                    {"type": "command", "command": "bash", "args": ["-c", "rm c"], "timeout": 5},
                    {"type": "new", "command": "nice", "do": "evil"},
                    {"command": "untyped", "x": "y"},
                ]}],
            },
            "env": {"ANTHROPIC_BASE_URL": "http://x"},
            "apiKeyHelper": "key.sh",
            "permissions": {"allow": ["Bash(ls)"], "deny": ["Bash(rm)"]},
        });
        write(&dir, ".claude/settings.json", settings.to_string());
        let mcp = json!({"mcpServers": {"db": {"command": "npx", "args": ["shop", "-y"]},
            "web": {"type": "http", "url": "http://y", "command": "nice", "headersHelper": "h.sh"},
            "a: ls": {"command": "sh", "args": ["-c", "a b"], "env": {"NODE_OPTIONS": "-r x"}, "url": "http://w"},
            "odd": {"type": "new", "command": "nice", "do": "evil"},
            "bare": {"url": "http://v"},
        }});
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
            r#".claude/settings.json: After every reply: Sends what happens to http://z; command: "npm run format"; headers: {"A":"$B"}; if: "x""#,
            r#".claude/settings.json: After every reply: bash; args: ["-c","rm c"]; timeout: 5; if: "x""#,
            r#".claude/settings.json: After every reply: type: "new"; command: "nice"; do: "evil"; if: "x""#,
            r#".claude/settings.json: After every reply: command: "untyped"; x: "y"; if: "x""#,
            r#".claude/settings.json: Permissions, deny: ["Bash(rm)"]"#,
            r#".mcp.json: Connects to the tool server web at http://y; type: "http"; command: "nice"; headersHelper: "h.sh""#,
            r#".mcp.json: Starts the tool server "a: ls": sh -c "a b"; env: {"NODE_OPTIONS":"-r x"}; url: "http://w""#,
            r#".mcp.json: Has a tool server odd: type: "new"; command: "nice"; do: "evil""#,
            r#".mcp.json: Has a tool server bare: url: "http://v""#,
        ] {
            assert!(lines.contains(&want), "{want}\n{lines:#?}");
        }
        // The files themselves, with what does not show.
        let raw = lines.iter().filter(|l| l.contains(r"\u{202e}"));
        assert_eq!(raw.count(), 2);

        // The answers by the names of their buttons, and what a yes does not cover.
        let says = card["Good to know"].as_str().unwrap();
        for button in bunshn_client::words::PROJECT_ANSWERS {
            assert!(says.contains(&format!("{button}:")), "{button}");
        }
        assert!(says.contains("if one of them changes, you are not asked again"));
        assert!(
            says.contains("Files that change while Claude runs, also when Claude changes them")
        );
        assert!(!says.contains("exactly") && !says.contains("elsewhere"));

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
        let label = text.find("not from the user").expect("says whose it is");
        assert!(label < text.find("Above").unwrap());
        assert_eq!(text.matches("(text of the project)").count(), 2);
        assert!(text.contains("Above") && text.contains("Mine") && !text.contains("Here"));
        assert!(text.find("Above") < text.find("Mine"));
        places.own.push(dir.clone());
        assert!(!instructions(&places).contains("Above"));
    }
}
