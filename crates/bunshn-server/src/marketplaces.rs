//! Where the plugin marketplaces are that a project's Claude settings take from this computer
//! (`extraKnownMarketplaces` with a path), and the plugins in them. Only finds; what a yes covers
//! is `project_trust.rs`.
//!
//! Claude takes a relative path from the top of the repository, and in a worktree from the top of
//! the main checkout. Here more places count, so that none is missed.

use std::path::{Component, Path, PathBuf};

use serde_json::Value;

use crate::skill_check::{MANIFEST, main_checkout};

const FOLDER: &str = ".claude-plugin";
const LIST: &str = ".claude-plugin/marketplace.json";

/// What Claude loads of a plugin by itself.
const PARTS: [&str; 9] = [
    MANIFEST,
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

/// The paths on this computer in `extraKnownMarketplaces` of some settings.
pub fn paths(settings: &Value) -> Vec<String> {
    let all = settings["extraKnownMarketplaces"].as_object();
    let paths = all.into_iter().flatten();
    paths.filter_map(|(_, m)| local(&m["source"])).collect()
}

/// The path that a source names, if it is not one inside something from the net.
fn local(source: &Value) -> Option<String> {
    let away = ["url", "repo", "package"]
        .iter()
        .any(|k| !source[k].is_null());
    let path = source["path"].as_str().or(source.as_str())?;
    (!away).then(|| path.to_owned())
}

/// Where `path`, in the settings of `folder`, can lead for a Claude in `cwd`. Those of the main
/// checkout are last.
pub fn places(path: &str, folder: &Path, cwd: &Path) -> Vec<Place> {
    let (mut here, mut main) = (Vec::new(), Vec::new());
    for start in [folder, cwd] {
        let mut dirs = vec![start];
        if let Some(top) = start.ancestors().position(|d| d.join(".git").exists()) {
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
    let place = |main: bool| {
        move |(nth, from): (usize, PathBuf)| {
            let at = from.join(path);
            let (list, root) = match at.is_file() {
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

/// The plugins of `list` that are beside it: name, folder and what the list says of each.
pub fn plugins<'a>(list: &'a Value, root: &Path) -> Vec<(String, PathBuf, &'a Value)> {
    let inner = list["metadata"]["pluginRoot"].as_str();
    let mut out = Vec::new();
    for entry in list["plugins"].as_array().into_iter().flatten() {
        let Some(source) = local(&entry["source"]) else {
            continue;
        };
        let ways = [Some(root.to_path_buf()), inner.map(|r| root.join(r))];
        for (way, from) in ways.into_iter().flatten().enumerate() {
            let dir = from.join(&source);
            if dir.is_dir() {
                let name = entry["name"].as_str().unwrap_or("?");
                out.push((format!("{name} {way}"), dir, entry));
            }
        }
    }
    out
}

/// What Claude loads of a plugin whose folder holds the whole project, by what `says`, its entry
/// and its manifest, name: the rest is the work itself, and changes all the time.
pub fn parts(says: &[&Value]) -> Vec<String> {
    fn named(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::String(s) if s.starts_with("./") => {
                let path = Path::new(s).components();
                let path = path.filter(|c| *c != Component::CurDir);
                let path = path.collect::<PathBuf>().to_string_lossy().into_owned();
                if !path.is_empty() {
                    out.push(path.replace('\\', "/"));
                }
            }
            Value::Array(all) => all.iter().for_each(|v| named(v, out)),
            Value::Object(all) => all.values().for_each(|v| named(v, out)),
            _ => {}
        }
    }
    let mut out = PARTS.map(str::to_owned).to_vec();
    says.iter().for_each(|v| named(v, &mut out));
    out.sort();
    out.dedup();
    out
}
