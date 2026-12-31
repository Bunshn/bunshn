//! What a project's folders hold (`Request::ProjectFacts`): read only when asked, with a limit
//! on everything, and never with a fetch.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bunshn_protocol::{FACTS_REPOS, ProjectFacts, ProjectId, RepoFacts};

use crate::{git, git_trust, near};

/// For one command, and for all of one request: what is not told by then is left open.
const ONE: Duration = Duration::from_secs(5);
const ALL: Duration = Duration::from_secs(20);
/// Entries of a project's folder that are looked through for repositories.
const LOOKED: usize = 500;
const AT_ONCE: usize = 4;

/// The facts of `projects`, each its id, its folder and its other folders.
pub(crate) fn of(projects: Vec<(ProjectId, String, Vec<String>)>, full: bool) -> Vec<ProjectFacts> {
    let until = Instant::now() + ALL;
    let facts = |(id, path, folders)| one(id, path, folders, full, until);
    projects.into_iter().map(facts).collect()
}

fn one(
    project_id: ProjectId,
    path: String,
    folders: Vec<String>,
    full: bool,
    until: Instant,
) -> ProjectFacts {
    let top = Path::new(&path);
    // A project without a folder has nothing to miss.
    let missing = !path.is_empty() && !is_dir(top);
    let mut found: Vec<(PathBuf, bool)> = Vec::new();
    if !path.is_empty() && !missing {
        if has_git(top) {
            found.push((top.to_owned(), true));
        } else {
            found.extend(inside(top).into_iter().map(|p| (p, false)));
            // A folder within a repository belongs to it.
            if found.is_empty() && in_repository(top) {
                found.push((top.to_owned(), true));
            }
        }
    }
    let extra = folders.iter().map(PathBuf::from);
    found.extend(extra.filter(|p| in_repository(p)).map(|p| (p, false)));
    let more = found.len() > FACTS_REPOS;
    found.truncate(FACTS_REPOS);
    // Each starts several processes: a few repositories at a time.
    let mut repos = Vec::with_capacity(found.len());
    for some in found.chunks(AT_ONCE) {
        std::thread::scope(|s| {
            let read = |(dir, top): &(PathBuf, bool)| {
                let (dir, top) = (dir.clone(), *top);
                s.spawn(move || repo(&dir, top, full, until))
            };
            let started: Vec<_> = some.iter().map(read).collect();
            repos.extend(started.into_iter().filter_map(|t| t.join().ok()));
        });
    }
    ProjectFacts {
        project_id,
        missing,
        repos,
        more,
    }
}

/// The repositories right inside `dir`, by name.
fn inside(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<PathBuf> = entries
        .take(LOOKED)
        .filter_map(Result::ok)
        // Not through a link: it could lead anywhere.
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .filter(|p| has_git(p))
        .collect();
    found.sort();
    found
}

fn in_repository(dir: &Path) -> bool {
    is_dir(dir) && dir.ancestors().any(has_git)
}

/// A link among the project's own folders is followed as the user chose it.
fn is_dir(dir: &Path) -> bool {
    near::opened([dir.to_path_buf()], || {
        near::metadata(dir).is_ok_and(|m| m.is_dir())
    })
}

/// Whether there is a `.git`, without following it: it could lead to another computer.
fn has_git(dir: &Path) -> bool {
    near::opened([dir.to_path_buf()], || {
        near::symlink_metadata(dir.join(".git")).is_ok()
    })
}

fn repo(dir: &Path, top: bool, full: bool, until: Instant) -> RepoFacts {
    // A folder somebody else made can name a repository on another computer: its files are
    // looked at first, and git is run in it only for what the user asked to see.
    let own = git_trust::own(dir);
    let counts = own.as_ref().is_some_and(|o| o.counts);
    let run = |args: &[&str]| {
        let left = until.saturating_duration_since(Instant::now()).min(ONE);
        if left.is_zero() || !counts {
            return None;
        }
        let out = git::run_git(dir, args, left).ok()?;
        out.ok.then_some(out.stdout)
    };
    let line = |out: Vec<u8>| {
        let line = String::from_utf8_lossy(&out).trim().to_owned();
        (!line.is_empty()).then_some(line)
    };
    let name = dir.file_name().map(|n| n.to_string_lossy().into_owned());
    let unread = own.is_none();
    let mut facts = RepoFacts {
        name: name.unwrap_or_default(),
        remote: own.and_then(|o| o.remote).map(without_user),
        top,
        branch: None,
        unpushed: None,
        uncommitted: None,
        unread,
    };
    if full {
        facts.branch = run(&["symbolic-ref", "--short", "-q", "HEAD"]).and_then(line);
        let count = ["rev-list", "--count", "--branches", "--not", "--remotes"];
        facts.unpushed = run(&count).and_then(line).and_then(|n| n.parse().ok());
        let status = [
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            // Not into them: their settings were not looked at.
            "--ignore-submodules=dirty",
        ];
        facts.uncommitted = run(&status).map(|out| {
            let entries = out.split(|b| *b == 0).filter(|e| !e.is_empty());
            entries.count().try_into().unwrap_or(u32::MAX)
        });
    }
    facts
}

/// A remote's address can carry a token: `https://user:token@host/…`. No client needs it.
fn without_user(url: String) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url;
    };
    let host_end = rest.find('/').unwrap_or(rest.len());
    match rest[..host_end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repository(dir: &Path, remote: &str) {
        std::fs::create_dir_all(dir).unwrap();
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "t"],
            &["config", "user.email", "t@example.com"],
            &["config", "remote.origin.url", remote],
            &["commit", "-q", "--allow-empty", "-m", "one"],
        ] {
            git::ok(dir, args).unwrap();
        }
    }

    fn facts(dir: &Path, folders: &[&Path], full: bool) -> ProjectFacts {
        let text = |p: &Path| p.to_string_lossy().into_owned();
        let folders = folders.iter().map(|p| text(p)).collect();
        of(vec![(ProjectId("p".into()), text(dir), folders)], full).remove(0)
    }

    #[test]
    fn a_folder_of_repositories_tells_each_of_them() {
        let dir = crate::temp::temp_dir("facts");
        let top = dir.join("harbour");
        repository(
            &top.join("app"),
            "https://user:secret@example.com/t/app.git",
        );
        repository(&top.join("api"), "git@example.com:t/api.git");
        std::fs::create_dir(top.join("notes")).unwrap();
        std::fs::write(top.join("app").join("new.txt"), "x").unwrap();
        let docs = dir.join("docs");
        repository(&docs, "https://example.com/t/docs");

        let short = facts(&top, &[&docs], false);
        let told: Vec<_> = short
            .repos
            .iter()
            .map(|r| (r.name.as_str(), r.remote.as_deref().unwrap(), r.top))
            .collect();
        assert_eq!(
            told,
            [
                ("api", "git@example.com:t/api.git", false),
                ("app", "https://example.com/t/app.git", false),
                ("docs", "https://example.com/t/docs", false),
            ]
        );
        assert!(short.repos.iter().all(|r| r.branch.is_none()));

        let full = facts(&top, &[], true);
        let app = &full.repos[1];
        assert_eq!(app.branch.as_deref(), Some("main"));
        // No remote branch is known, so the one commit is not pushed.
        assert_eq!((app.unpushed, app.uncommitted), (Some(1), Some(1)));
    }

    #[cfg(windows)]
    #[test]
    fn a_repository_on_another_computer_is_not_read() {
        let dir = crate::temp::temp_dir("facts");
        let brought = dir.join("top").join("brought");
        std::fs::create_dir_all(&brought).unwrap();
        std::fs::write(brought.join(".git"), r"gitdir: \\nowhere.invalid\share\x").unwrap();
        let told = facts(&dir.join("top"), &[], true);
        let repo = &told.repos[0];
        assert!(repo.unread && repo.remote.is_none() && repo.branch.is_none());
    }

    #[test]
    fn a_repository_whose_settings_name_others_is_not_read() {
        let dir = crate::temp::temp_dir("facts");
        let cases: [(&str, &str, &[u8]); 8] = [
            ("borrowed", "objects/info/alternates", b"../../x/objects\n"),
            ("included", "config", b"# \xff\n[include]\n\tpath = other\n"),
            (
                "partial",
                "config",
                b"[extensions]\n\tpartialClone = origin\n",
            ),
            (
                "quoted",
                "config",
                b"[core]\n\tworktree = \"\"//nowhere.invalid/x\n",
            ),
            (
                "remote-on-a-share",
                "config",
                b"[remote \"origin\"]\n\turl = //nowhere.invalid/x.git\n",
            ),
            ("spaced", "commondir", b" .\n"),
            (
                "unc",
                "config",
                b"[core]\n\texcludesFile = \\\\??\\\\UNC\\\\nowhere.invalid\\\\x\n",
            ),
            ("unfit", "HEAD", b"ref: nope\n"),
        ];
        for (name, file, text) in cases {
            let at = dir.join("top").join(name);
            repository(&at, "https://example.com/t/x");
            let file = at.join(".git").join(file);
            let mut old = std::fs::read(&file).unwrap_or_default();
            if file.ends_with("HEAD") {
                old.clear();
            }
            old.extend_from_slice(text);
            std::fs::write(&file, old).unwrap();
        }
        let told = facts(&dir.join("top"), &[], true);
        let told: Vec<_> = told
            .repos
            .iter()
            .map(|r| (r.name.as_str(), r.unread, r.unpushed.is_some()))
            .collect();
        assert_eq!(
            told,
            [
                ("borrowed", true, false),
                ("included", true, false),
                // Its remote is told, but nothing that could make it fetch is run.
                ("partial", false, false),
                ("quoted", true, false),
                ("remote-on-a-share", false, true),
                ("spaced", true, false),
                ("unc", true, false),
                ("unfit", true, false),
            ]
        );
    }

    #[test]
    fn a_folder_that_is_or_is_in_a_repository_and_one_that_is_gone() {
        let dir = crate::temp::temp_dir("facts");
        let top = dir.join("shop");
        repository(&top, "https://example.com/t/shop");
        repository(&top.join("inner"), "https://example.com/t/inner");
        let bare = top.join("bare");
        for folder in ["objects", "refs"] {
            std::fs::create_dir_all(bare.join(folder)).unwrap();
        }
        std::fs::write(bare.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(facts(&bare, &[], true).repos[0].unread);
        std::fs::create_dir(top.join("src")).unwrap();
        for folder in [top.clone(), top.join("src")] {
            let told = facts(&folder, &[], false);
            assert_eq!(told.repos.len(), 1, "{folder:?}");
            assert!(told.repos[0].top && !told.missing);
        }
        let gone = facts(&dir.join("gone"), &[], true);
        assert!(gone.missing && gone.repos.is_empty());
    }
}
