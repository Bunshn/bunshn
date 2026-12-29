//! What a `/name` at the start of a prompt would make Claude load from the project, and whether
//! that skill or old-style command allows itself tools, brings hooks or runs commands at load:
//! Claude does all three without a question, even in a folder that nobody trusts. Reads files and
//! judges them; whom to ask, and what the user said yes to, is `skill_ask.rs`.
//!
//! In doubt it finds something. More files count as `/name` than Claude would take (any case, all
//! folders above, every prefix), a setting it does not know is one to ask about, and so is a file
//! that it cannot read or understand.

use std::{
    io::{self, Read as _},
    path::{Component, Path, PathBuf},
};

use crate::near::{self, Near as _};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

/// The most of a skill's text that the user can be shown.
const TEXT_MAX: u64 = 256 * 1024;
/// The most files and bytes of a skill's folder that a yes can cover.
const FILES_MAX: usize = 2_000;
const BYTES_MAX: u64 = 20 * 1024 * 1024;
/// The most entries looked at in one `.claude/skills` or `.claude/commands`, and how deep.
const ENTRIES_MAX: usize = 5_000;
const DEPTH_MAX: usize = 16;
/// The most folders searched for a skill that Claude found below the thread's folder.
const BELOW_MAX: usize = 50_000;
/// Where a plugin says what it is.
pub const MANIFEST: &str = ".claude-plugin/plugin.json";
/// The most characters shown of one setting.
const SETTING_MAX: usize = 500;

/// Said of what a link leads to.
pub const NOT_SHOWN: &str =
    "Some of it is outside the project, or its name is odd. That is not shown";

const ELSEWHERE: &str = "A link leads to another computer or a device, where Bunshn does not look";

/// Settings that give a skill nothing it would have to ask for.
const HARMLESS: [&str; 20] = [
    "name",
    "description",
    "when_to_use",
    "argument-hint",
    "arguments",
    "disable-model-invocation",
    "user-invocable",
    "disallowed-tools",
    "model",
    "effort",
    "context",
    "background",
    "paths",
    "shell",
    "metadata",
    "license",
    "compatibility",
    "version",
    "author",
    "tags",
];

/// A skill or command that wants what the user has to allow.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub file: String,
    /// The file as it was read, at most `TEXT_MAX` of it.
    pub text: String,
    /// The other files in its folder: name and text.
    pub others: Vec<(String, String)>,
    /// Whether each of its files is text, so that nothing in them is left out here.
    pub whole: bool,
    /// What it wants, in words.
    pub wants: Vec<String>,
    /// The SHA-256 of all of its content. `None` if not all of it could be read or shown: a yes
    /// then holds for once.
    pub hash: Option<String>,
}

impl Found {
    fn unclear(file: &Path, why: impl Into<String>) -> Self {
        Self {
            file: label(file),
            text: String::new(),
            others: Vec::new(),
            whole: false,
            wants: vec![why.into()],
            hash: None,
        }
    }

    /// Names what the user was shown.
    pub fn id(&self) -> String {
        self.hash.clone().unwrap_or_else(|| {
            let all = format!("{}\0{}\0{:?}", self.file, self.text, self.wants);
            bunshn_client::fingerprint(all.as_bytes())
        })
    }
}

/// Where Claude looks for the skills of a project.
#[derive(Debug, Clone)]
pub struct Places {
    pub cwd: PathBuf,
    /// Folders given to it with `--add-dir`.
    pub folders: Vec<String>,
    /// The `.claude` folders with the user's own skills: those are not the project's.
    pub own: Vec<PathBuf>,
}

impl Places {
    /// Those that the user has chosen, wherever they are.
    pub fn dirs(&self) -> Vec<PathBuf> {
        let folders = self.folders.iter().map(PathBuf::from);
        let own = self.own.iter().cloned();
        folders.chain(own).chain([self.cwd.clone()]).collect()
    }
}

/// How the running Claude lists a command.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Listed {
    /// Not at all, not as the project's, or no Claude runs that could say.
    No,
    /// As the project's; `below`: from a folder below the one it runs in.
    Project { below: bool },
}

/// The name in a prompt that Claude takes for a command: only the very first word is one.
pub fn command(prompt: &str) -> Option<&str> {
    let name = prompt.strip_prefix('/')?;
    let name = name.split(|c: char| c.is_whitespace() || c == '\u{feff}');
    name.into_iter().next().filter(|n| !n.is_empty())
}

/// How `skills`, Claude's answer to `reload_skills`, has the command `name`.
pub fn listed(skills: &Value, name: &str) -> Listed {
    let rows = skills.as_array().into_iter().flatten();
    let mut rows = rows.filter(|r| {
        let aliases = r["aliases"].as_array().into_iter().flatten();
        r["source"] == "project" && aliases.chain([&r["name"]]).any(|n| n == name)
    });
    let below = |r: &Value| {
        let about = r["description"].as_str();
        about.is_some_and(|d| d.contains(".claude/skills"))
    };
    match rows.next() {
        Some(r) => Listed::Project {
            below: below(r) || rows.any(below),
        },
        None => Listed::No,
    }
}

/// Every file of the project that `/name` could be and that wants something.
pub fn look(name: &str, places: &Places, listed: Listed) -> Vec<Found> {
    near::opened(places.dirs(), || search(name, places, listed))
}

fn search(name: &str, places: &Places, listed: Listed) -> Vec<Found> {
    let mut search = Search::new(name);
    for dir in roots(name, places) {
        // Of `/apps/web:deploy` the project is above that folder.
        search.root = root_of(&places.cwd, &top_of(places, &dir));
        search.claude_folder(&dir.join(".claude"));
    }
    if let Listed::Project { below } = listed
        && (below || !search.matched)
    {
        search.matched = false;
        search.root = root_of(&places.cwd, &places.cwd);
        search.below(&places.cwd);
        if !search.matched {
            let why = "Claude has it from this project, but Bunshn cannot find its file";
            search.found.push(Found::unclear(&places.cwd, why));
        }
    }
    search.found
}

/// Whether the project has a skill in a folder of this name: also one that was made since Claude
/// last listed them.
pub fn in_project(name: &str, places: &Places) -> bool {
    // A colon would be a drive on Windows.
    let file = |root: PathBuf| root.join(".claude/skills").join(name).join("SKILL.md");
    let there = || {
        let mut roots = roots(name, places).into_iter();
        roots.any(|r| file(r).is_a_file())
    };
    !name.contains(':') && near::opened(places.dirs(), there)
}

/// The folders whose `.claude` Claude reads, and some more.
pub fn roots(name: &str, places: &Places) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let real = places.cwd.real_path().ok();
    for cwd in [Some(places.cwd.clone()), real].into_iter().flatten() {
        for dir in cwd.ancestors() {
            // A worktree without skills gets those of the main checkout.
            roots.extend(main_checkout(dir));
            roots.push(dir.to_path_buf());
        }
    }
    roots.extend(places.folders.iter().map(PathBuf::from));
    // `/apps/web:deploy` is the skill of a folder below.
    if let Some((folder, _)) = name.rsplit_once(':') {
        // No folder's name has a colon there, and asking for one is an error.
        let none = cfg!(windows) && folder.contains(':');
        let folder = Path::new(folder);
        let mut parts = folder.components();
        if !none && parts.all(|c| matches!(c, Component::Normal(_))) {
            let below: Vec<_> = roots.iter().map(|r| r.join(folder)).collect();
            roots.extend(below);
        }
    }
    let own = places.own.iter().filter_map(|d| d.real_path().ok());
    let mut seen: Vec<PathBuf> = own.collect();
    roots.retain(|r| {
        let Ok(real) = r.join(".claude").real_path() else {
            // Not there, or not to be read, which the search tells apart.
            return true;
        };
        let new = !seen.contains(&real);
        seen.push(real);
        new
    });
    roots
}

/// The nearest folder that `dir` is in, or is, of those that Claude goes by: the opened one, those
/// above it, their main checkouts and the additional ones.
fn top_of(places: &Places, dir: &Path) -> PathBuf {
    let real = places.cwd.real_path().ok();
    let cwds = [Some(&places.cwd), real.as_ref()].into_iter().flatten();
    let above = cwds.flat_map(|cwd| cwd.ancestors());
    let mains = above.clone().filter_map(main_checkout);
    let folders = places.folders.iter().map(PathBuf::from);
    let all = above.map(Path::to_path_buf).chain(mains).chain(folders);
    // `/P/web:x` can be the same folder as `p/web`.
    let real = |p: &Path| p.real_path().ok();
    let on_the_way: Vec<_> = dir.ancestors().filter_map(real).collect();
    let all = all.filter(|top| real(top).is_some_and(|top| on_the_way.contains(&top)));
    all.max_by_key(|top| top.components().count())
        .unwrap_or_else(|| dir.to_path_buf())
}

/// The Git folder of the worktree `dir`, and that of its main checkout.
pub fn git_folders(dir: &Path) -> Option<(PathBuf, PathBuf)> {
    let link = near::read_to_string(dir.join(".git")).ok()?;
    // Only to look on another computer tells it who the user is.
    let here = |path: &str| !crate::marketplaces::elsewhere(path);
    let git = link.trim().strip_prefix("gitdir:")?.trim();
    let git = dir.join(Some(git).filter(|g| here(g))?);
    let common = near::read_to_string(git.join("commondir")).ok()?;
    let common = Some(common).filter(|c| here(c))?;
    let common = git.join(common.trim()).real_path().ok()?;
    Some((git, common))
}

/// The main checkout, if `dir` is a worktree of it.
pub fn main_checkout(dir: &Path) -> Option<PathBuf> {
    let (_, common) = git_folders(dir)?;
    common.parent().map(Path::to_path_buf)
}

/// The same, if that one has `dir` as its worktree too. The files in `dir` can name any folder of
/// the user's as their main checkout; what is there is then not the project's to show.
pub fn true_main_checkout(dir: &Path) -> Option<PathBuf> {
    let (git, common) = git_folders(dir)?;
    let git = git.real_path().ok()?;
    let back = near::read_to_string(git.join("gitdir")).ok()?;
    let back = Some(back.trim()).filter(|b| !crate::marketplaces::elsewhere(b))?;
    let back = git.join(back).real_path().ok()?;
    let itself = back == dir.join(".git").real_path().ok()?;
    // As Git makes them. Any folder can be called "worktrees".
    let gits = common.ends_with(".git") && git.parent() == Some(&common.join("worktrees"));
    (itself && gits).then(|| common.parent().map(Path::to_path_buf))?
}

/// Git's folders of the repositories that `dir` is in, the nearest first. All worktrees of one have
/// the same.
pub fn repositories(dir: &Path) -> Vec<PathBuf> {
    let real = dir.real_path().unwrap_or_else(|_| dir.to_path_buf());
    let of = |dir: &Path| {
        let git = dir.join(".git");
        let common = git_folders(dir).map(|(_, common)| common);
        common.or_else(|| git.real_path().ok())
    };
    real.ancestors().filter_map(of).collect()
}

/// The folder that what is shown of `dir` has to be in, without links: `dir` itself, or the main
/// checkout that it is in, if that one knows of `cwd`.
pub fn root_of(cwd: &Path, dir: &Path) -> Option<PathBuf> {
    let root = dir.real_path().ok()?;
    let real = cwd.real_path().ok();
    let cwds = || [Some(cwd), real.as_deref()].into_iter().flatten();
    if cwds().any(|c| c.starts_with(dir)) {
        return Some(root);
    }
    let mut mains = cwds().flat_map(Path::ancestors).filter(|d| {
        let of = |main: PathBuf| dir.starts_with(main);
        main_checkout(d).is_some_and(of)
    });
    match mains.next() {
        Some(tree) => true_main_checkout(tree),
        None => Some(root),
    }
}

/// Whether `path` is in `root`, wherever links lead. What cannot be found is not.
pub fn inside(root: Option<&PathBuf>, path: &Path) -> bool {
    let real = path.real_path().ok();
    real.is_some_and(|p| root.is_some_and(|root| p.starts_with(root)))
}

/// The same for the file `name` of `dir`, as [`rest_of`] names it. An odd name is not that of the
/// file, so another one could have it. No step on the way may be outside, as its name is then.
pub fn inside_as(root: Option<&PathBuf>, dir: &Path, name: &str) -> bool {
    let path = dir.join(name);
    let steps = name.split('/').count();
    !name.contains('<') && path.ancestors().take(steps).all(|p| inside(root, p))
}

struct Search {
    /// In lower case: all of the typed name, and what stands behind its last colon.
    names: [String; 2],
    /// Something has the name, whether it wants anything or not.
    matched: bool,
    /// What is outside of it is not shown.
    root: Option<PathBuf>,
    found: Vec<Found>,
}

impl Search {
    fn new(name: &str) -> Self {
        let last = name.rsplit(':').next().unwrap_or(name);
        Self {
            names: [name.to_lowercase(), last.to_lowercase()],
            matched: false,
            root: None,
            found: Vec::new(),
        }
    }

    fn is(&self, name: &str) -> bool {
        self.names.contains(&name.to_lowercase())
    }

    fn unclear(&mut self, file: &Path, why: impl Into<String>) {
        self.matched = true;
        // What a link leads to has names of its own: then that of the link.
        let new = Found::unclear(self.out(file).unwrap_or(file), why);
        let same = |f: &Found| f.file == new.file && f.wants == new.wants;
        if !self.found.iter().any(same) {
            self.found.push(new);
        }
    }

    /// The first step of `path` that leads out of what can be shown.
    fn out<'a>(&self, path: &'a Path) -> Option<&'a Path> {
        let inside = |p: &Path| inside(self.root.as_ref(), p);
        let leaves = |p: &&Path| p.parent().is_some_and(inside) && !inside(p);
        let all: Vec<_> = path.ancestors().collect();
        let first = all.iter().rev().copied().find(leaves);
        let top = || all.iter().copied().find(|p| p.ends_with(".claude"));
        first.or_else(|| (!inside(path)).then(|| top().unwrap_or(path)))
    }

    fn claude_folder(&mut self, claude: &Path) {
        let skills = claude.join("skills");
        for path in self.entries(&skills) {
            self.file(&path.join("SKILL.md"), Some(&path));
            self.plugin(&path);
        }
        self.commands(&claude.join("commands"), 0);
    }

    /// A skill's folder can be a plugin: Claude then has all that it brings, as `/plugin:name` and
    /// by the name that a file gives itself. Its manifest can take these from any file, so it is
    /// asked about as a whole.
    fn plugin(&mut self, dir: &Path) {
        let mark = dir.join(".claude-plugin");
        if near::symlink_metadata(&mark).is_err_and(|e| gone(&e)) {
            return;
        }
        let files = match rest_of(dir, dir) {
            Ok(files) => files,
            // It could have any name.
            Err(e) => {
                return self.unclear(dir, format!("Not all of this plugin can be read: {e}"));
            }
        };
        let main = files.iter().find(|(n, _)| n.eq_ignore_ascii_case(MANIFEST));
        let main = main.map(|(_, bytes)| String::from_utf8_lossy(bytes).into_owned());
        let manifest = main.as_deref().map(|text| {
            let text = text.trim_start_matches('\u{feff}');
            serde_json::from_str::<Value>(text).unwrap_or_default()
        });
        let folder = dir.file_name().map(|n| n.to_string_lossy().to_lowercase());
        let own = manifest.as_ref().map(|m| m["name"].as_str());
        let typed = &self.names[0];
        let before = typed.rsplit_once(':').map(|(before, _)| before);
        let prefixed = before.is_some_and(|before| {
            own == Some(None)
                || before.split(':').any(|part| {
                    folder.as_deref() == Some(part)
                        || own.flatten().is_some_and(|n| n.to_lowercase() == part)
                })
        });
        let named = || {
            // Commands written into the manifest itself have settings too.
            manifest.as_ref().is_some_and(|m| m["commands"].is_object())
                || files.iter().any(|(name, bytes)| {
                    // The folder's own skill was looked at.
                    !name.eq_ignore_ascii_case("SKILL.md")
                        && (settings(&String::from_utf8_lossy(bytes)).names)
                            .is_none_or(|names| names.iter().any(|n| self.is(n)))
                })
        };
        if !prefixed && !named() {
            return;
        }
        self.matched = true;
        let own = |(name, _): &(String, Vec<u8>)| inside_as(self.root.as_ref(), dir, name);
        if self.out(dir).is_some() || !files.iter().all(own) {
            return self.unclear(dir, NOT_SHOWN);
        }
        self.found.push(Found {
            whole: all_text(&files),
            file: label(dir),
            text: main.unwrap_or_default(),
            hash: Some(hash_of(b"", &files)),
            others: files.into_iter().map(as_text).collect(),
            wants: vec![
                "It is a plugin: what it brings can allow itself tools and run commands".to_owned(),
            ],
        });
    }

    fn commands(&mut self, dir: &Path, depth: usize) {
        for path in self.entries(dir) {
            let Some(name) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
                continue;
            };
            // Follows links.
            if near::away(&path).is_some() {
                // It could be a folder with any name in it.
                self.unclear(&path, ELSEWHERE);
            } else if path.is_a_dir() {
                match depth < DEPTH_MAX {
                    true => self.commands(&path, depth + 1),
                    false => self.unclear(&path, "Its folders are too deep to look through"),
                }
            } else if name == "skill.md" {
                self.file(&path, Some(dir));
            } else if name.ends_with(".md") {
                self.file(&path, None);
            }
        }
    }

    /// What is in `dir`; nothing if there is no such folder.
    fn entries(&mut self, dir: &Path) -> Vec<PathBuf> {
        let read = near::read_dir(dir).and_then(|list| {
            let list = list.take(ENTRIES_MAX + 1).map(|e| e.map(|e| e.path()));
            list.collect::<io::Result<Vec<_>>>()
        });
        match read {
            Ok(list) if list.len() > ENTRIES_MAX => {
                self.unclear(dir, "It has too many files to look through");
                Vec::new()
            }
            Ok(list) => list,
            Err(e) if gone(&e) => Vec::new(),
            Err(e) => {
                self.unclear(dir, format!("It cannot be read: {e}"));
                Vec::new()
            }
        }
    }

    /// One file, and for a skill its folder. Judged, shown and hashed from one reading.
    fn file(&mut self, file: &Path, folder: Option<&Path>) {
        let own = folder.map_or_else(|| file.file_stem(), Path::file_name);
        let named = own.is_some_and(|n| self.is(&n.to_string_lossy()));
        let bytes = match read_file(file, TEXT_MAX + 1) {
            Ok(bytes) => bytes,
            Err(e) if gone(&e) => return,
            Err(e) => {
                // Claude cannot read another name out of it either, unless Bunshn did not try.
                if near::away(file).is_some() {
                    self.unclear(file, ELSEWHERE);
                } else if named {
                    self.unclear(file, format!("It cannot be read: {e}"));
                }
                return;
            }
        };
        let text = String::from_utf8_lossy(&bytes);
        let head = settings(&text);
        // Only a skill has a name in its settings.
        let renamed = folder.is_some()
            && match &head.names {
                Some(names) => names.iter().any(|n| self.is(n)),
                None => true,
            };
        if !named && !renamed {
            return;
        }
        self.matched = true;
        let mut wants = head.wants;
        if text.contains("!`") || text.contains("```!") {
            wants.push("Runs the commands behind each ! in it as it loads".to_owned());
        }
        let long = bytes.len() as u64 > TEXT_MAX;
        if long {
            wants.push("It is too long to show in full".to_owned());
        }
        if wants.is_empty() {
            return;
        }
        if self.out(file).is_some() {
            return self.unclear(file, NOT_SHOWN);
        }
        let own = |dir: &Path, rest: &[(String, Vec<u8>)]| {
            let mut all = rest.iter();
            all.all(|(name, _)| inside_as(self.root.as_ref(), dir, name))
        };
        let (mut others, mut hash, mut whole) = (Vec::new(), None, false);
        match folder.map_or_else(|| Ok(Vec::new()), |dir| rest_of(dir, file)) {
            Ok(rest) if folder.is_some_and(|dir| !own(dir, &rest)) => {
                wants.push(NOT_SHOWN.to_owned());
            }
            Ok(rest) => {
                hash = (!long).then(|| hash_of(&bytes, &rest));
                whole = !long && std::str::from_utf8(&bytes).is_ok() && all_text(&rest);
                others = rest.into_iter().map(as_text).collect();
            }
            Err(e) => wants.push(format!("Not all of its files can be read: {e}")),
        }
        self.found.push(Found {
            file: label(file),
            text: text.into_owned(),
            others,
            whole,
            wants,
            hash,
        });
    }

    /// Search the folders below `top`, whose own `.claude` was looked at. Links are not followed:
    /// what lies behind one is then not found, and asked about.
    fn below(&mut self, top: &Path) {
        let (mut open, mut seen) = (vec![top.to_path_buf()], 0);
        while let Some(dir) = open.pop() {
            seen += 1;
            if seen > BELOW_MAX {
                return self.unclear(top, "The project has too many folders to find its file");
            }
            for e in near::read_dir(&dir).into_iter().flatten() {
                let e = match e {
                    Ok(e) if e.file_type().is_ok_and(|t| t.is_dir()) => e,
                    Ok(_) => continue,
                    Err(e) => {
                        self.unclear(&dir, format!("Not all of it can be read: {e}"));
                        continue;
                    }
                };
                match e.file_name().to_str() {
                    Some(".git") => {}
                    Some(".claude") if dir != top => self.claude_folder(&e.path()),
                    _ => open.push(e.path()),
                }
            }
        }
    }
}

pub fn gone(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

pub fn read_file(file: &Path, max: u64) -> io::Result<Vec<u8>> {
    // Opening a pipe would wait for ever.
    if !near::metadata(file)?.is_file() {
        return Err(io::Error::other("it is not a file"));
    }
    let mut bytes = Vec::new();
    near::open(file)?.take(max).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// The files of a skill's folder but for `main`, by name. Follows links, as Claude does.
pub fn rest_of(dir: &Path, main: &Path) -> io::Result<Vec<(String, Vec<u8>)>> {
    let too_much = || io::Error::other("there are too many, or they are too large");
    let (mut rest, mut bytes) = (Vec::new(), 0);
    let mut open = vec![(dir.to_path_buf(), String::new(), 0)];
    let mut entries = 0;
    while let Some((at, prefix, depth)) = open.pop() {
        for e in near::read_dir(at)? {
            let e = e?;
            entries += 1;
            if entries > FILES_MAX || depth > DEPTH_MAX {
                return Err(too_much());
            }
            let (path, name) = (e.path(), e.file_name());
            let name = format!("{prefix}{}", escaped(&name));
            if path.is_a_dir() {
                open.push((path, format!("{name}/"), depth + 1));
            } else if path != main {
                let one = read_file(&path, BYTES_MAX + 1)?;
                bytes += one.len() as u64;
                if bytes > BYTES_MAX {
                    return Err(too_much());
                }
                rest.push((name, one));
            }
        }
    }
    rest.sort();
    Ok(rest)
}

/// A file as the user is shown it.
fn as_text((name, bytes): (String, Vec<u8>)) -> (String, String) {
    (name, String::from_utf8_lossy(&bytes).into_owned())
}

pub fn all_text(files: &[(String, Vec<u8>)]) -> bool {
    files.iter().all(|(_, b)| std::str::from_utf8(b).is_ok())
}

pub fn hash_of(main: &[u8], rest: &[(String, Vec<u8>)]) -> String {
    let mut h = Sha256::new();
    let mut add = |part: &[u8]| {
        // Its length first, so that nothing can move from one part to the next.
        h.update((part.len() as u64).to_le_bytes());
        h.update(part);
    };
    add(main);
    for (name, bytes) in rest {
        add(name.as_bytes());
        add(bytes);
    }
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// `path` without the mark that Windows gives a resolved one.
pub fn shown(path: &Path) -> String {
    let path = path.to_string_lossy();
    path.strip_prefix(r"\\?\").unwrap_or(&path).to_owned()
}

/// `path` for a card. No two have the same, and none looks like more than one line.
pub fn label(path: &Path) -> String {
    let all = escaped(path.as_os_str());
    all.strip_prefix(r"\\?\").unwrap_or(&all).to_owned()
}

/// `name` with a sign like `<U+D800>` for what is no text or breaks the line. No file on Windows
/// has a `<` in its name; elsewhere that is written so too.
pub fn escaped(name: &std::ffi::OsStr) -> String {
    let mut out = String::new();
    let put = |out: &mut String, c: char| match c {
        '<' | '\u{2028}' | '\u{2029}' => *out += &format!("<U+{:X}>", u32::from(c)),
        c if c.is_control() => *out += &format!("<U+{:X}>", u32::from(c)),
        c => out.push(c),
    };
    #[cfg(windows)]
    for c in char::decode_utf16(std::os::windows::ffi::OsStrExt::encode_wide(name)) {
        match c {
            Ok(c) => put(&mut out, c),
            Err(e) => out += &format!("<U+{:X}>", e.unpaired_surrogate()),
        }
    }
    #[cfg(not(windows))]
    for part in std::os::unix::ffi::OsStrExt::as_bytes(name).utf8_chunks() {
        part.valid().chars().for_each(|c| put(&mut out, c));
        for b in part.invalid() {
            out += &format!("<0x{b:X}>");
        }
    }
    out
}

#[derive(Default)]
struct Settings {
    wants: Vec<String>,
    /// The names it gives itself. `None`: it could be any.
    names: Option<Vec<String>>,
}

/// The settings at the top of a skill or an agent, between two lines of `---`, and whether that is
/// all of them. Not a YAML parser: it knows plain `key: value` lines, and takes everything else for
/// something to ask about. Else a key could hide, as `"allowed\x2dtools"` does, which Claude
/// understands.
pub fn head(text: &str) -> (Vec<(&str, String)>, bool) {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if !text.starts_with("---") {
        return (Vec::new(), true);
    }
    // All that YAML has ever taken for the end of a line.
    let breaks = ['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'];
    let mut lines = text.split(breaks);
    let mut clear = lines.next().is_some_and(|l| l.trim_end() == "---");
    let mut closed = false;
    let mut keys: Vec<(&str, String)> = Vec::new();
    for line in lines {
        if line.trim_end() == "---" {
            closed = true;
            break;
        }
        let blank = line.trim().is_empty() || line.starts_with('#');
        let more = line.starts_with([' ', '\t']) || line == "-" || line.starts_with("- ");
        if blank {
            continue;
        }
        match (more, keys.last_mut()) {
            (true, Some((_, value))) => {
                value.push('\n');
                value.push_str(line);
            }
            (true, None) => clear = false,
            (false, _) => match key(line) {
                Some((k, v)) => keys.push((k, v.to_owned())),
                None => clear = false,
            },
        }
    }
    (keys, clear && closed && !odd_breaks(text))
}

/// Whether the settings at the top of `text` have ends of a line that not everything takes for one.
/// They could then go on where they seem to stop.
fn odd_breaks(text: &str) -> bool {
    for (n, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.contains(['\r', '\u{85}', '\u{2028}', '\u{2029}']) {
            return true;
        }
        if n > 0 && line.trim_end() == "---" {
            break;
        }
    }
    false
}

fn settings(text: &str) -> Settings {
    let mut out = Settings {
        wants: Vec::new(),
        names: Some(Vec::new()),
    };
    let (keys, mut clear) = head(text);
    for (key, value) in &keys {
        let value = value.trim();
        let short: String = value.chars().take(SETTING_MAX).collect();
        match *key {
            "name" => match plain(value) {
                Some(name) => out.names.iter_mut().for_each(|n| n.push(name.to_owned())),
                None => clear = false,
            },
            "allowed-tools" if value.is_empty() => {}
            "allowed-tools" => out.wants.push(format!("Allows itself: {short}")),
            "hooks" => out.wants.push(format!("Brings hooks: {short}")),
            k if HARMLESS.contains(&k) => {}
            k => (out.wants).push(format!("Has a setting that Bunshn does not know: {k}")),
        }
    }
    if !clear {
        out.names = None;
        (out.wants).push("Bunshn cannot tell what its settings allow".to_owned());
    }
    out
}

/// A line `key: value` whose key is a plain word.
fn key(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once(':')?;
    let word = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let ends = value.is_empty() || value.starts_with([' ', '\t']);
    (!key.is_empty() && key.chars().all(word) && ends).then_some((key, value))
}

/// The value of a setting that is one simple word or text.
pub fn plain(value: &str) -> Option<&str> {
    let value = value.split(" #").next().unwrap_or(value).trim();
    // A tab can stand before a comment too.
    if value.contains(['\n', '\t', '\\']) {
        return None;
    }
    for quote in ['"', '\''] {
        if let Some(rest) = value.strip_prefix(quote) {
            return rest.strip_suffix(quote).filter(|v| !v.contains(quote));
        }
    }
    let odd = ['&', '*', '!', '|', '>', '%', '@', '`', '[', '{', '?'];
    (!value.starts_with(odd)).then_some(value)
}

#[cfg(test)]
pub(crate) mod tests {
    use serde_json::json;

    use super::*;
    use crate::temp::temp_dir;

    const RISKY: &str = "---\nallowed-tools: Bash(git *)\n---\nPush.\n";
    const PLAIN: &str = "---\ndescription: Says hello\n---\nSay hello.\n";

    fn write(dir: &Path, file: &str, text: &str) -> PathBuf {
        let file = dir.join(file);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, text).unwrap();
        file
    }

    fn places(cwd: &Path) -> Places {
        Places {
            cwd: cwd.to_path_buf(),
            folders: Vec::new(),
            own: Vec::new(),
        }
    }

    fn count(cwd: &Path, name: &str) -> usize {
        look(name, &places(cwd), Listed::No).len()
    }

    /// A folder link that needs no rights on Windows.
    pub(crate) fn link(at: &Path, to: &Path) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        #[cfg(windows)]
        {
            let plain = |p: &Path| p.to_string_lossy().replace('/', "\\");
            let made = std::process::Command::new("cmd")
                .args(["/c", "mklink", "/J", &plain(at), &plain(to)])
                .output()
                .unwrap();
            assert!(made.status.success());
        }
    }

    /// A link to a share that is not there: looking gives "os error 67".
    #[cfg(windows)]
    pub(crate) fn share_link(at: &Path, dir: bool) {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let to = r"\\localhost\no-such-share\x";
        match dir {
            true => std::os::windows::fs::symlink_dir(to, at).unwrap(),
            false => std::os::windows::fs::symlink_file(to, at).unwrap(),
        }
    }

    /// Windows signs the user in where it looks.
    #[cfg(windows)]
    #[test]
    fn a_link_to_another_computer_is_not_followed() {
        for (at, is_dir) in [
            (".claude", true),
            (".claude/skills", true),
            (".claude/skills/x", true),
            (".claude/skills/x/SKILL.md", false),
            (".claude/skills/x/.claude-plugin", true),
            (".claude/commands/x", true),
            (".claude/commands/x.md", false),
        ] {
            let dir = temp_dir("skill-share");
            share_link(&dir.join(at), is_dir);
            let found = look("x", &places(&dir), Listed::No);
            let said = format!("{found:?}");
            assert!(said.contains("another computer"), "{at}: {said}");
            assert!(!said.contains("os error"), "{at}: {said}");
            assert!(found.iter().all(|f| f.hash.is_none()), "{at}");
        }
    }

    /// The link leads to a file of this computer, but by the words of a device.
    #[cfg(windows)]
    #[test]
    fn a_link_that_leads_away_is_no_skill_of_the_project() {
        let dir = temp_dir("skill-away");
        let real = write(&dir, ".claude/skills/here/SKILL.md", PLAIN);
        let at = dir.join(".claude/skills/away/SKILL.md");
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        let to = format!(
            r"\\?\GLOBALROOT\GLOBAL??\{}",
            real.display().to_string().replace('/', "\\")
        );
        std::os::windows::fs::symlink_file(to, &at).unwrap();
        assert!(at.is_file(), "the test needs a link that works");
        assert!(in_project("here", &places(&dir)));
        assert!(!in_project("away", &places(&dir)));
    }

    #[test]
    fn a_command_is_the_very_first_word() {
        let cases = [
            ("/load", Some("load")),
            ("/load now", Some("load")),
            ("/load\tnow", Some("load")),
            ("/load\n\nmore", Some("load")),
            ("/apps/web:load x", Some("apps/web:load")),
            // Claude takes none of these for one.
            (" /load", None),
            ("\n/load", None),
            ("please /load", None),
            ("/ load", None),
            ("", None),
        ];
        for (prompt, want) in cases {
            assert_eq!(command(prompt), want, "{prompt:?}");
        }
    }

    #[test]
    fn what_a_skill_wants() {
        let wants = |text: &str| {
            let dir = temp_dir("wants");
            write(&dir, ".claude/skills/x/SKILL.md", text);
            look("x", &places(&dir), Listed::No)
                .pop()
                .map(|f| f.wants.join("; "))
        };
        let harmless = [
            PLAIN,
            "No settings at all",
            "",
            "---\nname: x\ndescription: |\n  Two\n  lines: here\nmetadata:\n  allowed-tools: none\n---\nHi",
            "---\r\ndescription: Windows\r\n---\r\nHi",
            "---\nallowed-tools:\n---\nHi",
            // Not at the very start, so Claude reads no settings.
            "\n---\nallowed-tools: Bash\n---\nHi",
            "Look at `this`! And !that",
        ];
        for text in harmless {
            assert_eq!(wants(text), None, "{text:?}");
        }
        let risky = [
            (RISKY, "Allows itself: Bash(git *)"),
            (
                "---\nallowed-tools:\n- Bash\n- Read\n---\n",
                "Allows itself: - Bash\n- Read",
            ),
            (
                "\u{feff}---\nallowed-tools: Bash\n---\n",
                "Allows itself: Bash",
            ),
            (
                "---\ndescription: a\rallowed-tools: Bash\n---\n",
                "Allows itself: Bash",
            ),
            ("---\nhooks:\n  Stop: []\n---\n", "Brings hooks: Stop: []"),
            ("Now: !`date`", "Runs the commands behind"),
            ("```!\ndate\n```", "Runs the commands behind"),
            ("---\nagent: loose\n---\n", "does not know: agent"),
            (
                "---\nAllowed-Tools: Bash\n---\n",
                "does not know: Allowed-Tools",
            ),
            // What it cannot read for sure. The first is a real key to Claude.
            ("---\n\"allowed\\x2dtools\": Bash\n---\n", "cannot tell"),
            ("---\n{allowed-tools: Bash}\n---\n", "cannot tell"),
            ("---\n<<: *x\n---\n", "cannot tell"),
            ("---\n  allowed-tools: Bash\n---\n", "cannot tell"),
            ("---\ndescription: never ends\n", "cannot tell"),
            ("---\nname: a\t# x\n---\n", "cannot tell"),
        ];
        for (text, want) in risky {
            let got = wants(text).unwrap_or_default();
            assert!(got.contains(want), "{text:?}: {got}");
        }
    }

    #[test]
    fn a_skill_is_found_wherever_claude_finds_it() {
        let dir = temp_dir("found");
        let cwd = dir.join("repo/app");
        std::fs::create_dir_all(&cwd).unwrap();
        write(&cwd, ".claude/skills/here/SKILL.md", RISKY);
        write(
            &cwd,
            ".claude/skills/a/SKILL.md",
            &RISKY.replacen("---\n", "---\nname: \"other\" # x\n", 1),
        );
        write(&cwd, ".claude/commands/old.md", RISKY);
        write(&cwd, ".claude/commands/git/deep.md", RISKY);
        write(&cwd, ".claude/commands/folder/SKILL.md", RISKY);
        write(&cwd, "apps/web/.claude/skills/nested/SKILL.md", RISKY);
        write(&dir, "repo/.claude/skills/above/SKILL.md", RISKY);
        write(&dir, "elsewhere/linked/SKILL.md", RISKY);
        link(
            &cwd.join(".claude/skills/link"),
            &dir.join("elsewhere/linked"),
        );
        write(&dir, "extra/.claude/skills/added/SKILL.md", RISKY);
        let mut places = places(&cwd);
        places.folders = vec![dir.join("extra").to_string_lossy().into_owned()];
        for name in [
            "here",
            "HERE",
            "a",
            "other",
            "old",
            "git:deep",
            "folder",
            "apps/web:nested",
            "above",
            "link",
            "added",
            "extra:added",
        ] {
            let found = look(name, &places, Listed::No);
            assert_eq!(found.len(), 1, "{name}: {found:?}");
            if name == "link" {
                // It is outside the project.
                assert!(found[0].hash.is_none() && found[0].text.is_empty());
                continue;
            }
            assert!(
                found[0].hash.is_some() && found[0].text == RISKY || name == "a" || name == "other"
            );
        }
        assert!(look("unknown", &places, Listed::No).is_empty());
        // The user's own are not the project's.
        places.own = vec![dir.join("repo/.claude")];
        assert!(look("above", &places, Listed::No).is_empty());
    }

    #[test]
    fn what_a_link_leads_to_is_not_shown() {
        let secret = "---\nSECRET: SECRET\nhooks: SECRET\n---\nSECRET\n";
        for at in [
            ".claude",
            ".claude/skills/x",
            ".claude/skills",
            ".claude/skills/x/more",
        ] {
            let root = temp_dir("skill-link-out");
            let dir = root.join("p");
            std::fs::create_dir_all(&dir).unwrap();
            for file in ["SKILL.md", "x/SKILL.md", "skills/x/SKILL.md"] {
                write(&root, &format!("own/{file}"), secret);
            }
            if at.ends_with("more") {
                write(&dir, ".claude/skills/x/SKILL.md", RISKY);
            }
            link(&dir.join(at), &root.join("own"));
            let found = look("x", &places(&dir), Listed::No);
            assert_eq!(found.len(), 1, "{at}");
            assert!(!format!("{found:?}").contains("SECRET"), "{at}: {found:?}");
            assert!(!found[0].whole && found[0].hash.is_none(), "{at}");
        }
    }

    /// `/p:x` in the folder `p` does not make the folder above it the project.
    #[test]
    fn no_name_makes_the_project_larger() {
        let root = temp_dir("skill-above");
        let dir = root.join("p");
        write(&root, "own/key", "SECRET");
        for (at, name) in [
            ("", "p:x"),
            ("sub/", "p/sub:x"),
            ("sub/", "P/sub:x"),
            ("sub/", "sub:x"),
        ] {
            let skill = format!("{at}.claude/skills/x");
            write(&dir, &format!("{skill}/SKILL.md"), RISKY);
            if !dir.join(&skill).join("more").exists() {
                link(&dir.join(&skill).join("more"), &root.join("own"));
            }
            let found = look(name, &places(&dir), Listed::No);
            // Where letters in capitals count it is another folder.
            assert!(!found.is_empty() || name.contains('P'), "{name}");
            assert!(!format!("{found:?}").contains("SECRET"), "{found:?}");
            assert!(found.iter().all(|f| !f.whole && f.hash.is_none()));
        }
    }

    #[test]
    fn a_folder_behind_a_link_is_not_named() {
        let root = temp_dir("skill-names");
        let dir = root.join("p");
        write(&root, "own/SECRET/SKILL.md", "---\nodd\n---\n");
        write(&root, "own/SECRET2/a/b/c/d/e/f/g/h/i/j/k/x.md", RISKY);
        std::fs::create_dir_all(dir.join(".claude/commands")).unwrap();
        link(&dir.join(".claude/commands/x"), &root.join("own"));
        // And back in again.
        write(&dir, "back/SKILL.md", "---\nodd\n---\n");
        link(&root.join("own/SECRET3"), &dir.join("back"));
        let found = look("any", &places(&dir), Listed::No);
        assert!(!found.is_empty());
        assert!(!format!("{found:?}").contains("SECRET"), "{found:?}");
        assert!(found.iter().all(|f| f.hash.is_none()));
    }

    /// Only Git's own folder says of which checkout a worktree is.
    #[test]
    fn a_folder_called_worktrees_makes_no_main_checkout() {
        let root = temp_dir("skill-worktrees");
        let dir = root.join("dev/worktrees/p");
        write(&dir, ".git", "gitdir: g");
        write(&dir, "g/commondir", "../../..");
        write(&dir, "g/gitdir", "../.git");
        assert!(main_checkout(&dir).is_some());
        assert_eq!(true_main_checkout(&dir), None);
    }

    #[test]
    fn a_worktree_has_the_skills_of_its_main_checkout() {
        let dir = temp_dir("worktree");
        write(&dir, "main/.claude/skills/x/SKILL.md", RISKY);
        write(&dir, "main/.git/worktrees/wt/commondir", "../..\n");
        let git = dir.join("main/.git/worktrees/wt");
        write(&dir, "wt/.git", &format!("gitdir: {}\n", git.display()));
        std::fs::create_dir_all(dir.join("wt/sub")).unwrap();
        assert_eq!(count(&dir.join("wt/sub"), "x"), 1);
    }

    /// Claude has loaded one from a folder below, or knows one that is not to be found.
    #[test]
    fn what_claude_lists_is_looked_for() {
        let dir = temp_dir("listed");
        write(&dir, "apps/web/.claude/skills/x/SKILL.md", RISKY);
        write(&dir, "apps/web/.claude/skills/y/SKILL.md", PLAIN);
        let rows = json!([
            {"name": "x", "source": "project",
             "description": "Mine (from apps/web/.claude/skills \u{2014} applies there)"},
            {"name": "z", "aliases": ["y"], "source": "project", "description": "Mine"},
            {"name": "mine", "source": "user", "description": "Mine"},
        ]);
        let is = |name| listed(&rows, name);
        assert_eq!(is("x"), Listed::Project { below: true });
        assert_eq!(is("y"), Listed::Project { below: false });
        assert_eq!((is("mine"), is("no")), (Listed::No, Listed::No));

        let found = |name| look(name, &places(&dir), is(name));
        assert_eq!((found("x").len(), count(&dir, "x")), (1, 0));
        assert!(found("y").is_empty());
        let lost = found("z").pop().unwrap();
        assert!(lost.hash.is_none() && lost.wants[0].contains("cannot find"));
        // A harmless one at the top does not hide the one below.
        write(&dir, ".claude/skills/x/SKILL.md", PLAIN);
        assert_eq!(found("x").len(), 1);
    }

    #[test]
    fn what_cannot_be_read_is_asked_about_each_time() {
        let dir = temp_dir("unreadable");
        std::fs::create_dir_all(dir.join(".claude/skills/x/SKILL.md")).unwrap();
        let found = look("x", &places(&dir), Listed::No);
        assert!(found.len() == 1 && found[0].hash.is_none(), "{found:?}");
        assert_eq!(count(&dir, "y"), 0);
        // One whose settings are unclear could have any name.
        write(
            &dir,
            ".claude/skills/odd/SKILL.md",
            "---\n\"n\\x61me\": y\n---\n",
        );
        assert_eq!(count(&dir, "y"), 1);
        let long = format!("{RISKY}{}", "x".repeat(TEXT_MAX as usize));
        write(&dir, ".claude/skills/long/SKILL.md", &long);
        assert!(
            look("long", &places(&dir), Listed::No)
                .iter()
                .all(|f| f.hash.is_none() || f.text != RISKY)
        );
    }

    #[test]
    fn any_change_in_its_folder_is_another_content() {
        let dir = temp_dir("hash");
        write(&dir, ".claude/skills/x/SKILL.md", RISKY);
        let hash = || {
            look("x", &places(&dir), Listed::No)[0]
                .hash
                .clone()
                .unwrap()
        };
        let first = hash();
        assert_eq!(first, hash());
        let script = write(&dir, ".claude/skills/x/scripts/a.sh", "echo 1");
        let second = hash();
        write(&dir, ".claude/skills/x/scripts/a.sh", "echo 2");
        let third = hash();
        std::fs::rename(&script, script.with_file_name("b.sh")).unwrap();
        let fourth = hash();
        write(
            &dir,
            ".claude/skills/x/SKILL.md",
            &RISKY.replace("Push", "Pull"),
        );
        let all = [&first, &second, &third, &fourth, &hash()];
        let distinct: std::collections::HashSet<_> = all.into_iter().collect();
        assert_eq!(distinct.len(), 5);
        // The card has the other files.
        let found = || look("x", &places(&dir), Listed::No).remove(0);
        assert!(found().whole);
        std::fs::write(dir.join(".claude/skills/x/z.sh"), b"a\xff").unwrap();
        let shown = [("scripts/b.sh", "echo 2"), ("z.sh", "a\u{fffd}")];
        let shown = shown.map(|(name, text)| (name.to_owned(), text.to_owned()));
        assert_eq!((found().others, found().whole), (shown.to_vec(), false));
        // The skill's own file is no different.
        std::fs::remove_file(dir.join(".claude/skills/x/z.sh")).unwrap();
        let odd = [RISKY.as_bytes(), b"\xff"].concat();
        std::fs::write(dir.join(".claude/skills/x/SKILL.md"), odd).unwrap();
        assert!(!found().whole);
    }

    #[test]
    fn a_plugin_is_asked_about_as_a_whole() {
        let dir = temp_dir("plugin");
        let manifest = ".claude/skills/pl/.claude-plugin/plugin.json";
        write(&dir, manifest, r#"{"name": "Other"}"#);
        write(&dir, ".claude/skills/pl/skills/go/SKILL.md", PLAIN);
        let named = "---\nname: fancy\n---\n";
        let command = write(&dir, ".claude/skills/pl/commands/a.md", named);
        for name in ["pl:go", "PL:any", "other:go", "pl:sub:go", "fancy"] {
            let found = look(name, &places(&dir), Listed::No);
            assert!(found.len() == 1 && found[0].hash.is_some(), "{name}");
        }
        for name in ["go", "compact", "no:go", "pl"] {
            assert_eq!(count(&dir, name), 0, "{name}");
        }
        let hash = || look("pl:go", &places(&dir), Listed::No)[0].hash.clone();
        let first = hash();
        std::fs::write(&command, format!("{named}more")).unwrap();
        assert_ne!(hash(), first);
        // One that does not say its name for sure could have any.
        write(&dir, manifest, "{name: x}");
        assert_eq!((count(&dir, "no:go"), count(&dir, "go")), (1, 0));
        write(&dir, manifest, r#"{"name": "x", "commands": {"go": {}}}"#);
        assert_eq!(count(&dir, "any"), 1);
        std::fs::remove_file(dir.join(manifest)).unwrap();
        assert_eq!((count(&dir, "pl:go"), count(&dir, "no:go")), (1, 0));
    }
}
