//! Where the plugin marketplaces are that a project's Claude settings take from this computer
//! (`extraKnownMarketplaces` with a path), and the plugins in them. Only finds; what a yes covers
//! is `project_trust.rs`.
//!
//! Claude takes a relative path from the top of the repository, and in a worktree from the top of
//! the main checkout. Here more places count, so that none is missed.

use std::path::{Component, Path, PathBuf, Prefix};

use serde_json::Value;

use crate::{
    near::{self, Near as _},
    skill_check::{MANIFEST, main_checkout, shown},
};

const FOLDER: &str = ".claude-plugin";
pub const LIST: &str = ".claude-plugin/marketplace.json";

/// What Claude loads of a plugin by itself.
const PARTS: [&str; 13] = [
    "bin",
    MANIFEST,
    "SKILL.md",
    "settings.json",
    "workflows",
    ".mcp.json",
    ".lsp.json",
    "hooks",
    "monitors",
    "commands",
    "agents",
    "skills",
    "output-styles",
];

/// A place where the list of a marketplace can be.
pub struct Place {
    /// In the main checkout of the worktree that the thread is in.
    pub main: bool,
    /// Tells the places of one path apart, alike in every checkout.
    pub nth: usize,
    pub list: PathBuf,
    /// What the plugins' paths start from.
    pub root: PathBuf,
}

/// Where a source is from when it is not on this computer. Claude goes by this word, whatever else
/// the source says.
const AWAY: [&str; 8] = [
    "github",
    "git",
    "git-subdir",
    "url",
    "npm",
    "settings",
    "hostPattern",
    "pathPattern",
];

/// Fields of a plugin that name no file.
const TEXTS: [&str; 10] = [
    "source",
    "name",
    "displayName",
    "description",
    "version",
    "author",
    "keywords",
    "category",
    "tags",
    "license",
];

/// The paths on this computer in `extraKnownMarketplaces` of some settings.
pub fn paths(settings: &Value) -> Vec<String> {
    let all = settings["extraKnownMarketplaces"].as_object();
    let paths = all.into_iter().flatten();
    paths.filter_map(|(_, m)| local(&m["source"])).collect()
}

/// Whether the user's `settings` have the marketplace `name` at `path`. Claude notes one of a
/// project elsewhere, but not here.
pub fn added(settings: &Value, name: &str, path: &str) -> bool {
    let at = local(&settings["extraKnownMarketplaces"][name]["source"]);
    let real = |p: &str| {
        let sure = !elsewhere(p) && Path::new(p).is_absolute();
        sure.then(|| Path::new(p).real_path().ok())?
    };
    at.is_some_and(|at| real(&at).is_some_and(|at| real(path) == Some(at)))
}

/// The marketplaces that the plugins which some settings turn on are of.
pub fn enabled(settings: &Value) -> Vec<String> {
    let all = settings["enabledPlugins"].as_object();
    let on = all.into_iter().flatten().filter(|(_, on)| **on != false);
    on.filter_map(|(name, _)| Some(name.rsplit_once('@')?.1.to_owned()))
        .collect()
}

/// The path that a source names, if it is on this computer.
pub fn local(source: &Value) -> Option<String> {
    let away = source["source"].as_str().is_some_and(|s| AWAY.contains(&s));
    let path = source.as_str().or(source["path"].as_str())?;
    (!away).then(|| path.to_owned())
}

/// Whether `path` can lead to another computer or to a device: already to look there would do
/// something.
pub fn elsewhere(path: &str) -> bool {
    cfg!(windows) && path.trim_start().replace('/', "\\").starts_with(r"\\")
}

/// What `path` is from each of `starts`, and the root of its drive for `D:folder`, which is from
/// the folder that a program has open there.
fn from(path: &str) -> (PathBuf, Option<PathBuf>) {
    let at = Path::new(path);
    if let Ok(below) = at.strip_prefix("~") {
        return (crate::shared::home().join(below), None);
    }
    let mut parts = at.components();
    match parts.next() {
        Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)) && !at.has_root() => {
            let drive = format!("{}\\", p.as_os_str().to_string_lossy());
            (parts.as_path().to_path_buf(), Some(drive.into()))
        }
        _ => (at.to_path_buf(), None),
    }
}

/// `path` without links, as it was if there is no such place on this computer.
fn real(path: &Path) -> PathBuf {
    let real = path.real_path().map(|p| PathBuf::from(shown(&p)));
    real.ok()
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| path.to_path_buf())
}

/// Where `path`, in the settings of `folder`, can lead for a Claude in `cwd`. Those of the main
/// checkout are last.
pub fn places(path: &str, folder: &Path, cwd: &Path) -> Vec<Place> {
    let (path, drive) = from(path);
    let (mut here, mut main) = (Vec::new(), Vec::new());
    // Behind a link the repository is another one.
    for start in &[
        folder.to_path_buf(),
        cwd.to_path_buf(),
        real(folder),
        real(cwd),
    ] {
        let mut dirs = vec![start.as_path()];
        if let Some(top) = start.ancestors().position(|d| d.join(".git").is_there()) {
            dirs = start.ancestors().take(top + 1).collect();
        }
        let top = dirs[dirs.len() - 1];
        let other = main_checkout(top);
        for dir in dirs {
            let nth = here.len();
            here.push((nth, dir.to_path_buf()));
            if let (Some(other), Ok(below)) = (&other, dir.strip_prefix(top)) {
                main.push((nth, other.join(below)));
            }
        }
    }
    here.extend(drive.map(|drive| (here.len(), drive)));
    let path = &path;
    let place = |main: bool| {
        move |(nth, from): (usize, PathBuf)| {
            let at = from.join(path);
            let (list, root) = match at.is_a_file() {
                true => {
                    let dir = at.parent().unwrap_or(&at);
                    let up = dir.parent().filter(|_| dir.ends_with(FOLDER));
                    (at.clone(), up.unwrap_or(dir).to_path_buf())
                }
                false => (at.join(LIST), at),
            };
            Place {
                main,
                nth,
                list,
                root,
            }
        }
    };
    let here = here.into_iter().map(place(false));
    here.chain(main.into_iter().map(place(true))).collect()
}

/// A plugin that is on this computer, by the list of its marketplace.
pub struct Offered<'a> {
    pub name: &'a str,
    /// Where it can be; none if there is no such folder.
    pub dirs: Vec<PathBuf>,
    /// See [`elsewhere`]. It was not looked for.
    pub elsewhere: bool,
    /// See [`near::odd`]. `dirs` are then all that it could be.
    pub odd: bool,
    pub entry: &'a Value,
}

/// The plugins of `list` that are on this computer.
pub fn plugins<'a>(list: &'a Value, root: &Path) -> Vec<Offered<'a>> {
    let inner = list["metadata"]["pluginRoot"].as_str();
    let mut out = Vec::new();
    for entry in list["plugins"].as_array().into_iter().flatten() {
        let Some(source) = local(&entry["source"]) else {
            continue;
        };
        let elsewhere = elsewhere(&source) || inner.is_some_and(elsewhere);
        let odd = near::odd(&source) || inner.is_some_and(near::odd);
        let mut dirs = Vec::new();
        if !elsewhere {
            let mut roots = vec![root.to_path_buf()];
            if let Some((inner, drive)) = inner.map(from) {
                roots.extend(drive.map(|d| d.join(&inner)));
                roots.push(root.join(inner));
            }
            let (source, drive) = from(&source);
            roots.extend(drive);
            dirs.extend(roots.into_iter().map(|r| r.join(&source)));
            // One that is not looked at is told so when it is read.
            dirs.retain(|d| odd || d.is_a_dir() || near::away(d).is_some());
        }
        out.push(Offered {
            name: entry["name"].as_str().unwrap_or("?"),
            dirs,
            elsewhere,
            odd,
            entry,
        });
    }
    out
}

/// What Claude loads of a plugin whose folder holds the whole project, by what `says`, its entries
/// and its manifest, name: the rest is the work itself, and changes all the time. With each, whether
/// it is a part for sure; else it can be an argument of a command too.
pub fn parts(says: &[&Value]) -> Vec<(String, bool)> {
    fn named(v: &Value, sure: bool, out: &mut Vec<(String, bool)>) {
        match v {
            Value::String(s) if !s.is_empty() => {
                let mut path = PathBuf::new();
                for part in Path::new(s).components() {
                    match part {
                        Component::CurDir => {}
                        Component::Normal(part) => path.push(part),
                        // Claude refuses those that lead out of the folder.
                        Component::ParentDir if path.pop() => {}
                        _ => return,
                    }
                }
                let path = path.to_string_lossy();
                let path = match cfg!(windows) {
                    true => path.replace('\\', "/"),
                    false => path.into_owned(),
                };
                out.push((path, sure));
            }
            Value::Array(all) => all.iter().for_each(|v| named(v, sure, out)),
            Value::Object(all) => all.values().for_each(|v| named(v, false, out)),
            _ => {}
        }
    }
    let mut out = PARTS.map(|part| (part.to_owned(), true)).to_vec();
    for (key, v) in says.iter().filter_map(|v| v.as_object()).flatten() {
        if !TEXTS.contains(&key.as_str()) {
            named(v, true, &mut out);
        }
        // These name files one step further in.
        let inner = v.as_object().into_iter().flatten();
        for (inner, v) in inner {
            match key.as_str() {
                "commands" => named(&v["source"], true, &mut out),
                "experimental" if !TEXTS.contains(&inner.as_str()) => named(v, true, &mut out),
                _ => {}
            }
        }
    }
    // The sure one of two first.
    out.sort_by(|a, b| (&a.0, b.1).cmp(&(&b.0, a.1)));
    out.dedup_by(|b, a| a.0 == b.0);
    out
}
