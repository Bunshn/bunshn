//! Git for a thread's own checkout (the user's repository), as opposed to the shadow repository
//! in `checkpoint.rs`. Every call is a short-lived `git` child with a timeout, no terminal
//! prompts and no optional index writes, so it can neither hang nor disturb the user's repo.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

use anyhow::{Result, anyhow, bail};
use bunshn_protocol::{DirtyFile, DirtyStatus, GitStatus, MergeOutcome, PrState};

use crate::{
    checkpoint::{Output, run_with, system_curl},
    git_trust,
};

pub(crate) const LOCAL: Duration = Duration::from_secs(60);
pub(crate) const NETWORK: Duration = Duration::from_secs(120);
pub(crate) const WORKTREE_ADD: Duration = Duration::from_secs(300);
const MAX_DIRTY: usize = 5000;

#[allow(clippy::disallowed_methods)]
pub(crate) fn command(cwd: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    // A look at what has changed does not go into the repositories inside, whose settings can name
    // programs too. The option also holds against a `.gitmodules`.
    let mut settings = 0;
    while args.get(settings) == Some(&"-c") {
        settings += 2;
    }
    let looks = args
        .get(settings)
        .is_some_and(|a| ["status", "diff"].contains(a));
    let looks = looks.then_some(settings);
    let at = looks.map_or(0, |n| n + 1);
    let apart = looks.map(|_| "--ignore-submodules=dirty");
    let args = [&args[..at], apart.as_slice(), &args[at..]].concat();
    cmd.args([
        "-c",
        "core.quotepath=false",
        "-c",
        "core.longpaths=true",
        "-c",
        "core.fsmonitor=false",
        // A repository could have Git for Windows drop what carries these to the programs git
        // starts. This is git's own list.
        "-c",
        "core.unsetenvvars=PERL5LIB",
    ])
    .args(args)
    .current_dir(cwd)
    // `git config` would read this file and not the settings that hold.
    .env_remove("GIT_CONFIG")
    // Fail instead of asking: no terminal prompt, no credential-manager UI, no index refresh.
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GCM_INTERACTIVE", "never")
    .env("GIT_OPTIONAL_LOCKS", "0")
    // Paths are file names, not globs: `[id].tsx` must not also match `i.tsx`.
    .env("GIT_LITERAL_PATHSPECS", "1");
    cmd
}

/// Run git with no hook ([`Quiet`]): the files a hook would come from are an agent's or
/// another branch's. Only the user's Commit and Push run them ([`run_hooked`]).
pub fn run_git(cwd: &Path, args: &[&str], timeout: Duration) -> Result<Output> {
    run_git_in(cwd, args, None, timeout)
}

pub(crate) fn run_git_in(
    cwd: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
) -> Result<Output> {
    // These run no hook as they are called here: they update no ref, index or working tree, and
    // read no object. A partial clone fetches a missing object, which updates refs, so whatever
    // may read one is not among them. `config` must be: [`Quiet::of`] calls it.
    let inert = matches!(
        args,
        ["config" | "check-ref-format" | "var", ..] | ["remote"]
    );
    if inert || reads_symbolic_ref(args) {
        return run_with(command(cwd, args), stdin, timeout);
    }
    if says_where(args) {
        git_trust::stays_here(cwd)?;
        return run_with(command(cwd, args), stdin, timeout);
    }
    run_git_under(cwd, args, stdin, timeout, &git_trust::settings(cwd)?)
}

/// [`run_git_in`] for a caller that also wants a value of the settings. They are the guard: read
/// them right before this, with no other command in between, as an agent can change them any time.
pub(crate) fn run_git_under(
    cwd: &Path,
    args: &[&str],
    stdin: Option<&[u8]>,
    timeout: Duration,
    settings: &[git_trust::Setting],
) -> Result<Output> {
    git_trust::check(cwd, settings)?;
    let quiet = Quiet::with(settings)?;
    let mut cmd = command(cwd, &[&quiet.args()[..], args].concat());
    quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
    run_with(cmd, stdin, timeout)
}

/// `check-ignore` for [`ignored`]. It knows no literal paths, and fails where they are asked for; a
/// path that starts with `./` is none of git's patterns.
pub(crate) fn ask_ignored(mut cmd: Command, paths: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
    cmd.env_remove("GIT_LITERAL_PATHSPECS");
    let ask = paths.iter().map(|p| [b"./", &p[..], b"\0"].concat());
    let out = run_with(cmd, Some(&ask.collect::<Vec<_>>().concat()), LOCAL)?;
    // 1: it found none.
    if !matches!(out.code, Some(0 | 1)) {
        bail!("git check-ignore: {}", out.stderr.trim());
    }
    let found = out.stdout.split(|b| *b == 0);
    Ok(found
        .filter_map(|p| p.strip_prefix(b"./"))
        .map(<[u8]>::to_vec)
        .collect())
}

/// Those of `paths`, from the top of the checkout `root`, that git ignores and does not track.
pub(crate) fn ignored(root: &Path, paths: &[Vec<u8>]) -> Result<Vec<String>> {
    let quiet = Quiet::of(root)?;
    let args = ["check-ignore", "--stdin", "-z"];
    let mut cmd = command(root, &[&quiet.args()[..], &args].concat());
    quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
    let found = ask_ignored(cmd, paths)?;
    let text = |p: Vec<u8>| String::from_utf8_lossy(&p).into_owned();
    Ok(found.into_iter().map(text).collect())
}

/// Whether `args` only ask where the repository is, which can always be told. Git then reads no
/// object, index or ref, so it runs no hook or program whatever the settings say. Only these exact
/// forms: with a revision behind them git could fetch what a partial clone lacks.
fn says_where(args: &[&str]) -> bool {
    matches!(
        args,
        ["rev-parse", "--show-toplevel" | "--is-inside-work-tree"]
            | ["rev-parse", "--path-format=absolute", "--git-common-dir"]
            | ["rev-parse", "--git-path", _]
            | ["rev-parse", "--path-format=absolute", "--git-path", _]
    )
}

/// `symbolic-ref` with one name and no option that writes: it reads.
fn reads_symbolic_ref(args: &[&str]) -> bool {
    let [command, rest @ ..] = args else {
        return false;
    };
    let (options, names): (Vec<&str>, Vec<&str>) = rest.iter().partition(|a| a.starts_with('-'));
    *command == "symbolic-ref"
        && names.len() == 1
        && options
            .iter()
            .all(|o| ["-q", "--quiet", "--short", "--no-recurse"].contains(o))
}

/// Whether git reads `url` as a place in the file system, and if so which. `Err`: it is one, but
/// not one that can be followed here.
fn local_path(url: &str) -> Result<Option<&str>, ()> {
    // As git tells them apart.
    let name = |s: &str| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
    };
    if let Some(path) = url.strip_prefix("file://") {
        let drive = |p: &str| cfg!(windows) && p.get(1..2) == Some(":");
        let path = match path.strip_prefix('/') {
            Some(rest) if drive(rest) => rest,
            Some(_) => path,
            // `file://host/…`
            None if drive(path) => path,
            None => return Err(()),
        };
        return if path.contains('%') {
            Err(())
        } else {
            followed(path).map(Some)
        };
    }
    let other = |mark| url.split_once(mark).is_some_and(|(head, _)| name(head));
    if other("://") || other("::") {
        return Ok(None);
    }
    // Git takes any one character before a colon for a drive.
    let drive = cfg!(windows) && url.chars().nth(1) == Some(':');
    // `host:path`, over ssh.
    let ssh = url
        .split_once(':')
        .is_some_and(|(host, _)| !host.contains('/'));
    if ssh && !drive {
        return Ok(None);
    }
    followed(url).map(Some)
}

/// `path`, unless git reads it as another one than the file system does: it puts a home folder in
/// place of `~`, drops what is in brackets, and on Windows has a shell that rewrites a path from
/// the root.
fn followed(path: &str) -> Result<&str, ()> {
    let rooted = cfg!(windows) && path.starts_with('/') && !path.starts_with("//");
    if rooted || path.starts_with(['~', '[']) || path.contains("@[") {
        return Err(());
    }
    Ok(path)
}

/// Git's answer to `rev-parse` with `args`, which runs nothing: `None` if it has none.
fn told(cwd: &Path, git_dir: Option<&Path>, args: &[&str]) -> Result<Option<String>> {
    let mut cmd = command(cwd, &[&["rev-parse"], args].concat());
    if let Some(dir) = git_dir {
        cmd.env("GIT_DIR", dir);
    }
    let out = run_with(cmd, None, LOCAL)?;
    let said = String::from_utf8_lossy(&out.stdout);
    Ok(out
        .ok
        .then(|| said.trim_end_matches(['\r', '\n']).to_owned()))
}

/// The repository that takes a push to `path`, looked for as git's receiving side does.
fn receiving(base: &Path, path: &str) -> Result<Option<PathBuf>> {
    let path = match path.trim_end_matches('/') {
        "" => "/",
        path => path,
    };
    for end in ["/.git", "", ".git/.git", ".git"] {
        let at = format!("{path}{end}");
        let file = base.join(&at).is_file();
        if let Some(dir) = told(base, None, &["--resolve-git-dir", &at])? {
            return Ok(Some(base.join(dir)));
        }
        // Git goes no further than a file.
        if file {
            break;
        }
    }
    Ok(None)
}

/// The common folder of the repository in `git_dir`, as git writes it: it does not take the `\\?\`
/// form that comparing paths needs.
fn common_of(base: &Path, git_dir: &Path) -> Result<PathBuf> {
    let args = ["--path-format=absolute", "--git-common-dir"];
    let Some(common) = told(base, Some(git_dir), &args)? else {
        bail!("git cannot read the repository in {}", git_dir.display());
    };
    Ok(PathBuf::from(common))
}

/// An error if taking a push would have the repository in `git_dir` run a program that the user
/// has not been asked about. `own`: it is the project's, whose hooks the user's push runs.
fn check_receiving(cwd: &Path, git_dir: &Path, common: &Path, own: bool) -> Result<()> {
    let of = |dir: &Path| git_trust::settings_in(dir, &[("GIT_DIR", dir)]);
    let mut settings = of(git_dir)?;
    // A push can write into a worktree, which may have settings of its own.
    if settings
        .iter()
        .any(|s| s.key == "extensions.worktreeconfig")
    {
        for tree in std::fs::read_dir(common.join("worktrees"))
            .into_iter()
            .flatten()
        {
            settings.extend(of(&tree?.path())?);
        }
    }
    let refused = |what: String| {
        anyhow!(
            "the push goes into a repository on this computer ({}) that {what}, so Bunshn does \
             not push. Change the remote's address, or push from a terminal",
            git_dir.display()
        )
    };
    if own {
        return git_trust::check(cwd, &settings);
    }
    if let Some(s) = settings.iter().find(|s| {
        let program =
            ["hook.", "include"].iter().any(|p| s.key.starts_with(p)) || s.key == "core.hookspath";
        s.own && (program || git_trust::unknown(&s.key, &s.value))
    }) {
        return Err(refused(format!("has settings of its own ({})", s.key)));
    }
    // A folder the user's own settings name by its full path holds the user's hooks.
    let named = settings.iter().rev().find(|s| s.key == "core.hookspath");
    let hooks = match named.map(|s| s.value.as_str()) {
        Some(path) if path.starts_with('~') || Path::new(path).has_root() => return Ok(()),
        Some(path) => git_dir.join(path),
        None => common.join("hooks"),
    };
    let entries = match std::fs::read_dir(hooks) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(refused(format!("has hooks that cannot be read: {e}"))),
    };
    for entry in entries.into_iter().flatten() {
        if entry?.path().extension() != Some("sample".as_ref()) {
            return Err(refused("has hooks".to_owned()));
        }
    }
    Ok(())
}

/// How the command line of a push to `remote` from `cwd` begins, after an error if it cannot be told where
/// it goes, or if a repository on this computer that takes it would run a program. `hooked`: the
/// hooks of the project's own repository may run, as for the user's push.
pub(crate) fn push_args(cwd: &Path, remote: &str, hooked: bool) -> Result<Vec<String>> {
    let unknown = |what: &str| {
        anyhow!(
            "Bunshn cannot tell where a push to {what} goes, so it does not push. Push from a \
             terminal"
        )
    };
    let settings = git_trust::settings(cwd)?;
    // Git prints one address a line: one with a line break would read as two.
    let broken = |text: &str| text.contains(['\n', '\r']);
    if settings.iter().any(|s| {
        (s.key.starts_with("remote.") || s.key.starts_with("url."))
            && (broken(&s.key) || broken(&s.value))
    }) {
        return Err(unknown(remote));
    }
    // A group of this name is pushed to in place of the remote.
    if settings.iter().any(|s| {
        let group = s.key.strip_prefix("remotes.");
        group.is_some_and(|g| g.eq_ignore_ascii_case(remote))
    }) {
        return Err(unknown(remote));
    }
    let has = |end: &str| {
        let key = format!("remote.{remote}.{end}");
        settings.iter().any(|s| s.key == key)
    };
    let dirs = ["--path-format=absolute", "--git-common-dir"];
    let Some(here) = told(cwd, None, &dirs)? else {
        return Err(unknown(remote));
    };
    let here = std::fs::canonicalize(here)?;
    let asked = |args: &[&str]| -> Result<String> {
        let out = run_git(cwd, args, LOCAL)?;
        if !out.ok {
            return Err(unknown(remote));
        }
        // Not trimmed: a space is part of an address.
        String::from_utf8(out.stdout).map_err(|_| unknown(remote))
    };
    let urls = if has("url") || has("pushurl") {
        asked(&["remote", "get-url", "--push", "--all", "--", remote])?
    } else {
        // A name with no address in the settings is the address itself, unless an old file of
        // git's gives it one.
        let old = ["remotes", "branches"];
        if old.iter().any(|d| here.join(d).join(remote).is_file()) || broken(remote) {
            return Err(unknown(remote));
        }
        // As git rewrites one for a push: by the longest `pushInsteadOf`, else by `insteadOf`.
        let rewrites = settings.iter().filter_map(|s| {
            let base = s.key.strip_prefix("url.")?.strip_suffix(".pushinsteadof")?;
            let rest = remote.strip_prefix(s.value.as_str())?;
            Some((s.value.len(), format!("{base}{rest}")))
        });
        let rewrites: Vec<_> = rewrites.collect();
        match rewrites.iter().map(|(length, _)| *length).max() {
            Some(longest) => {
                let all = rewrites.iter().filter(|(length, _)| *length == longest);
                all.map(|(_, url)| format!("{url}\n")).collect()
            }
            None => asked(&["ls-remote", "--get-url", "--", remote])?,
        }
    };

    // Git reads a relative address from the top of the checkout, if it is in it.
    let top = told(cwd, None, &["--show-toplevel"])?.map(PathBuf::from);
    let top = top.filter(|top| {
        let real = |p: &Path| std::fs::canonicalize(p).ok();
        real(cwd)
            .zip(real(top))
            .is_some_and(|(c, t)| c.starts_with(t))
    });
    let base = top.unwrap_or_else(|| cwd.to_path_buf());

    let (mut all_here, mut any_here, mut any_own) = (true, false, false);
    for url in urls.split('\n').map(|u| u.trim_end_matches('\r')) {
        if url.is_empty() {
            continue;
        }
        let path = match local_path(url) {
            Ok(Some(path)) => path,
            Ok(None) => {
                all_here = false;
                continue;
            }
            Err(()) => return Err(unknown(url)),
        };
        let Some(git_dir) = receiving(&base, path)? else {
            bail!(
                "Bunshn finds no repository at {url}, so it does not push. Change the remote's \
                 address, or push from a terminal"
            );
        };
        any_here = true;
        let common = common_of(&base, &git_dir)?;
        let own = std::fs::canonicalize(&common)? == here && hooked;
        any_own |= own;
        check_receiving(cwd, &git_dir, &common, own)?;
    }
    let mut args = Vec::new();
    // Should git take an address for a folder here that was not read as one, it does not go on.
    if !any_here {
        args.extend(["-c".to_owned(), "protocol.file.allow=never".to_owned()]);
    }
    args.extend(["push".to_owned(), "--no-recurse-submodules".to_owned()]);
    // Over ssh this would name the program to run there.
    if any_here && all_here && !has("receivepack") {
        let mut receive = "git -c core.fsmonitor=false -c core.unsetenvvars=PERL5LIB".to_owned();
        // Also against a hook put there after the look. Those of the project's own repository
        // run for the user's push.
        if !any_own {
            let none = format!("{}/none", std::env::current_exe()?.display());
            let none = crate::files::slashed(&none).replace('\'', "'\\''");
            receive += &format!(" -c 'core.hooksPath={none}'");
        }
        args.push(format!("--receive-pack={receive} receive-pack"));
    }
    Ok(args)
}

/// Run git with the user's hooks.
fn run_hooked(cwd: &Path, args: &[&str], timeout: Duration) -> Result<Output> {
    run_with(command(cwd, args), None, timeout)
}

/// Run git and require success; returns trimmed stdout.
pub fn ok(cwd: &Path, args: &[&str]) -> Result<String> {
    let out = run_git(cwd, args, LOCAL)?;
    if !out.ok {
        bail!("git {}: {}", args.join(" "), out.stderr.trim());
    }
    Ok(out.text())
}

/// Whether `path` is the top-level directory of a git work tree.
pub fn is_repo_root(path: &Path) -> bool {
    let Ok(top) = ok(path, &["rev-parse", "--show-toplevel"]) else {
        return false;
    };
    match (std::fs::canonicalize(top), std::fs::canonicalize(path)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

/// Whether `path` is inside a git work tree at all.
pub fn is_repo(path: &Path) -> bool {
    ok(path, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|s| s == "true")
}

pub fn current_branch(cwd: &Path) -> Option<String> {
    ok(cwd, &["symbolic-ref", "-q", "--short", "HEAD"])
        .ok()
        .filter(|b| !b.is_empty())
}

/// `git status --porcelain=v2 -b` plus the remote facts the UI wants.
pub fn status(cwd: &Path, is_worktree: bool) -> Result<GitStatus> {
    let settings = git_trust::settings(cwd)?;
    let args = [
        "status",
        "--porcelain=v2",
        "-b",
        "-z",
        "--untracked-files=all",
    ];
    let out = run_git_under(cwd, &args, None, LOCAL, &settings)?;
    if !out.ok {
        bail!("git status: {}", out.stderr.trim());
    }
    let mut st = parse_status(&out.stdout);
    st.is_worktree = is_worktree;
    st.remote_url = git_trust::value(&settings, "remote.origin.url")
        .filter(|u| !u.is_empty())
        .map(sanitize_url);
    st.default_branch = default_branch(cwd);
    Ok(st)
}

/// How many commits its upstream does not have; `None` without an upstream.
pub fn ahead(cwd: &Path) -> Option<u32> {
    let args = ["rev-list", "--count", "@{upstream}..HEAD"];
    ok(cwd, &args).ok()?.parse().ok()
}

pub fn remote_url(cwd: &Path) -> Option<String> {
    ok(cwd, &["config", "--get", "remote.origin.url"])
        .ok()
        .filter(|u| !u.is_empty())
}

/// `url` shown to clients: credentials embedded in it are removed.
pub fn sanitize_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_owned();
    };
    let host_end = rest.find('/').unwrap_or(rest.len());
    match rest[..host_end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_owned(),
    }
}

pub(crate) fn default_branch(cwd: &Path) -> Option<String> {
    if let Ok(head) = ok(
        cwd,
        &["symbolic-ref", "-q", "--short", "refs/remotes/origin/HEAD"],
    ) && let Some(name) = head.strip_prefix("origin/")
    {
        return Some(name.to_owned());
    }
    let refs = ok(
        cwd,
        &[
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/main",
            "refs/heads/master",
        ],
    )
    .ok()?;
    let names: Vec<&str> = refs.lines().collect();
    ["main", "master"]
        .into_iter()
        .find(|n| names.contains(n))
        .map(str::to_owned)
}

pub fn parse_status(stdout: &[u8]) -> GitStatus {
    let mut st = GitStatus {
        branch: None,
        upstream: None,
        ahead: 0,
        behind: 0,
        dirty_files: Vec::new(),
        is_worktree: false,
        remote_url: None,
        default_branch: None,
    };
    let mut tokens = stdout
        .split(|b| *b == 0)
        .filter(|t| !t.is_empty())
        .map(|t| String::from_utf8_lossy(t).into_owned());
    while let Some(tok) = tokens.next() {
        if let Some(h) = tok.strip_prefix("# ") {
            let (key, val) = h.split_once(' ').unwrap_or((h, ""));
            match key {
                "branch.head" if val != "(detached)" => st.branch = Some(val.to_owned()),
                "branch.upstream" => st.upstream = Some(val.to_owned()),
                "branch.ab" => {
                    let num = |s: &str| s.trim_start_matches(['+', '-']).parse().unwrap_or(0);
                    let mut it = val.split(' ');
                    st.ahead = it.next().map_or(0, num);
                    st.behind = it.next().map_or(0, num);
                }
                _ => {}
            }
            continue;
        }
        let kind = tok.as_bytes().first().copied();
        let (xy, path) = match kind {
            Some(b'1') => {
                let f: Vec<&str> = tok.splitn(9, ' ').collect();
                if f.len() < 9 {
                    continue;
                }
                (f[1].to_owned(), f[8].to_owned())
            }
            Some(b'2') => {
                let f: Vec<&str> = tok.splitn(10, ' ').collect();
                if f.len() < 10 {
                    continue;
                }
                let (xy, path) = (f[1].to_owned(), f[9].to_owned());
                tokens.next(); // the original path
                (xy, path)
            }
            Some(b'u') => {
                let f: Vec<&str> = tok.splitn(11, ' ').collect();
                if f.len() < 11 {
                    continue;
                }
                if st.dirty_files.len() < MAX_DIRTY {
                    st.dirty_files.push(DirtyFile {
                        path: f[10].to_owned(),
                        status: DirtyStatus::Conflicted,
                        staged: false,
                    });
                }
                continue;
            }
            Some(b'?') => {
                if st.dirty_files.len() < MAX_DIRTY {
                    st.dirty_files.push(DirtyFile {
                        path: tok[2..].to_owned(),
                        status: DirtyStatus::Untracked,
                        staged: false,
                    });
                }
                continue;
            }
            _ => continue,
        };
        let mut c = xy.chars();
        let (x, y) = (c.next().unwrap_or('.'), c.next().unwrap_or('.'));
        let status = if x == 'D' || y == 'D' {
            DirtyStatus::Deleted
        } else {
            match if x != '.' { x } else { y } {
                'A' => DirtyStatus::Added,
                'R' | 'C' => DirtyStatus::Renamed,
                _ => DirtyStatus::Modified,
            }
        };
        if st.dirty_files.len() < MAX_DIRTY {
            st.dirty_files.push(DirtyFile {
                path,
                status,
                staged: x != '.',
            });
        }
    }
    st
}

/// Local branches, then remote-tracking ones as `origin/x`.
pub fn list_branches(cwd: &Path) -> Result<Vec<String>> {
    let out = ok(
        cwd,
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    Ok(out
        .lines()
        .filter(|r| !r.ends_with("/HEAD"))
        .filter_map(|r| {
            r.strip_prefix("refs/heads/")
                .or_else(|| r.strip_prefix("refs/remotes/"))
        })
        .map(str::to_owned)
        .collect())
}

/// Lowercase ASCII words joined by `-`, at most 40 characters; `thread` if nothing is left.
pub fn slugify(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_matches('-');
    let out: String = out.chars().take(40).collect();
    let out = out.trim_matches('-');
    if out.is_empty() {
        "thread".to_owned()
    } else {
        out.to_owned()
    }
}

/// The start of a worktree branch unless the user changed it.
pub const DEFAULT_PREFIX: &str = "bunshn/";

/// Whether `prefix` can start a branch name. Never empty: the prefix is also how a deleted
/// thread's branch is known to be one Bunshn made.
pub fn check_prefix(cwd: &Path, prefix: &str) -> Result<()> {
    if prefix.is_empty() || prefix.len() > 40 || prefix.starts_with('-') {
        bail!("the branch prefix must be 1 to 40 characters and not start with -");
    }
    let name = format!("refs/heads/{prefix}x");
    if !run_git(cwd, &["check-ref-format", &name], LOCAL)?.ok {
        bail!("git does not allow branch names that start with {prefix}");
    }
    Ok(())
}

/// The git identity commits are made with, as `name <email>`.
pub fn author(cwd: &Path) -> Option<String> {
    let get = |key| {
        ok(cwd, &["config", "--get", key])
            .ok()
            .filter(|v| !v.is_empty())
    };
    let name = get("user.name")?;
    Some(match get("user.email") {
        Some(email) => format!("{name} <{email}>"),
        None => name,
    })
}

/// Create `<root>/<thread slug>` as a worktree of `project` on a new branch `<prefix><slug>` from
/// `base` (default HEAD). The slug is made unique among existing directories and branches.
/// Returns (path, branch).
pub fn add_worktree(
    project: &Path,
    root: &Path,
    prefix: &str,
    title: &str,
    base: Option<&str>,
) -> Result<(PathBuf, String)> {
    add_within(project, root, prefix, title, base, WORKTREE_ADD)
}

fn add_within(
    project: &Path,
    root: &Path,
    prefix: &str,
    title: &str,
    base: Option<&str>,
    timeout: Duration,
) -> Result<(PathBuf, String)> {
    if !is_repo_root(project) {
        bail!("project is not the root of a git repository");
    }
    let base = base
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .unwrap_or("HEAD");
    if base.starts_with('-') {
        bail!("invalid base: {base}");
    }
    if ok(
        project,
        &["rev-parse", "--verify", "-q", &format!("{base}^{{commit}}")],
    )
    .is_err()
    {
        bail!(
            "cannot create a worktree from {base}: {}",
            if base == "HEAD" {
                "the repository has no commits yet"
            } else {
                "no such branch or commit"
            }
        );
    }
    let slug = slugify(title);
    std::fs::create_dir_all(root)?;
    let mut n = 1;
    let (path, branch) = loop {
        let name = if n == 1 {
            slug.clone()
        } else {
            format!("{slug}-{n}")
        };
        let branch = format!("{prefix}{name}");
        let taken = ok(
            project,
            &[
                "rev-parse",
                "--verify",
                "-q",
                &format!("refs/heads/{branch}"),
            ],
        )
        .is_ok();
        let path = root.join(&name);
        if !taken {
            // The folder also keeps the name from another thread asking at the same time.
            match std::fs::create_dir(&path) {
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                made => {
                    made?;
                    break (path, branch);
                }
            }
        }
        n += 1;
    };
    add_at(project, &path, &branch, base, timeout)?;
    Ok((path, branch))
}

fn add_at(project: &Path, path: &Path, branch: &str, base: &str, timeout: Duration) -> Result<()> {
    let dir = path.to_string_lossy();
    // The files come second, so that the check is made in the new worktree too.
    let add = [
        "worktree",
        "add",
        "--no-checkout",
        "--no-track",
        "-b",
        branch,
    ];
    let added = run_git(project, &[&add[..], &[&dir, base]].concat(), timeout).and_then(|out| {
        if !out.ok {
            return Ok(out);
        }
        let there = git_trust::settings(path)?;
        let instead = "Work in the project folder instead, or";
        git_trust::check_made(path, &there, "a new worktree", instead)?;
        run_git(path, &["reset", "-q", "--hard"], timeout)
    });
    let err = match added {
        Ok(out) if out.ok => return Ok(()),
        Ok(out) => anyhow!("git worktree add: {}", out.stderr.trim()),
        Err(e) => e,
    };
    // One cut off by the time limit is left behind, and locked.
    let _ = run_git(project, &["worktree", "unlock", &dir], LOCAL);
    let as_made = still_at(project, branch, base);
    let _ = remove_worktree_within(REMOVE_BRIEF, project, path, branch, as_made, true);
    Err(err)
}

/// Whether the branch is at the commit `base`, so that deleting it loses nothing.
pub fn still_at(project: &Path, branch: &str, base: &str) -> bool {
    let of = |rev: String| ok(project, &["rev-parse", "--verify", "-q", &rev]).ok();
    let tip = of(format!("refs/heads/{branch}^{{commit}}"));
    tip.is_some() && tip == of(format!("{base}^{{commit}}"))
}

/// A name for the branch of a new worktree that no branch has, from a thread's title.
pub fn free_branch(project: &Path, prefix: &str, title: &str) -> String {
    let slug = slugify(title);
    let names = (2..).map(|n| format!("{prefix}{slug}-{n}"));
    std::iter::once(format!("{prefix}{slug}"))
        .chain(names.take(1000))
        .find(|b| !has_branch(project, b))
        .unwrap_or_default()
}

pub fn has_branch(cwd: &Path, name: &str) -> bool {
    let full = format!("refs/heads/{name}");
    ok(cwd, &["rev-parse", "--verify", "-q", &full]).is_ok()
}

/// Like [`add_worktree`], on the new branch `branch` from the commit `base`. `begin` hears of the
/// folder before git writes anything.
pub fn add_worktree_on(
    project: &Path,
    root: &Path,
    branch: &str,
    base: &str,
    begin: impl FnOnce(&Path) -> Result<()>,
) -> Result<PathBuf> {
    if !is_repo_root(project) {
        bail!("project is not the root of a git repository");
    }
    let full = format!("refs/heads/{branch}");
    if branch.starts_with('-')
        || branch == "HEAD"
        || !run_git(project, &["check-ref-format", &full], LOCAL)?.ok
    {
        bail!("git does not allow a branch to be called {branch}");
    }
    // The clean-up after a failure deletes the branch: it must be the one made here.
    if has_branch(project, branch) {
        bail!("there is a branch {branch} already");
    }
    let slug = slugify(branch.rsplit('/').next().unwrap_or(branch));
    std::fs::create_dir_all(root)?;
    let names = (2..).map(|n| format!("{slug}-{n}"));
    for name in std::iter::once(slug.clone()).chain(names.take(1000)) {
        let path = root.join(name);
        match std::fs::create_dir(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            made => made?,
        }
        if let Err(e) = begin(&path) {
            let _ = std::fs::remove_dir(&path);
            return Err(e);
        }
        add_at(project, &path, branch, base, WORKTREE_ADD)?;
        return Ok(path);
    }
    bail!("no folder is free for {branch}")
}

/// How long a removal goes on while a program holds a file in the folder: one that was just ended
/// can take this long to exit on a busy machine. Elsewhere an open file does not stop a delete, so
/// what fails there does not get better.
const REMOVE_HELD: Duration = Duration::from_secs(if cfg!(windows) { 30 } else { 3 });

/// For a caller that keeps others waiting, as a move does.
pub const REMOVE_BRIEF: Duration = Duration::from_secs(3);

/// Remove a worktree, then optionally delete its branch. A branch with unmerged work is only
/// deleted when `force`.
pub fn remove_worktree(
    project: &Path,
    worktree: &Path,
    branch: &str,
    delete_branch: bool,
    force: bool,
) -> Result<Option<String>> {
    remove_worktree_within(REMOVE_HELD, project, worktree, branch, delete_branch, force)
}

/// [`remove_worktree`], giving up after `limit` on a folder that cannot be deleted.
pub fn remove_worktree_within(
    limit: Duration,
    project: &Path,
    worktree: &Path,
    branch: &str,
    delete_branch: bool,
    force: bool,
) -> Result<Option<String>> {
    let path = worktree.to_string_lossy();
    let mut args = vec!["worktree", "remove"];
    if force {
        args.push("--force");
    }
    args.push(&path);
    // Without force git first looks at what has changed there, under the settings of that folder.
    if !force && worktree.join(".git").is_file() {
        Quiet::of(worktree)?;
    }
    let mut start = Instant::now();
    let mut attempts = 0;
    let mut undeleted = None;
    let mut delay = Duration::from_millis(100);
    let mut last = String::new();
    // Whether git has let go of the worktree, so that only the folder is left.
    let mut unregistered = false;
    loop {
        if !unregistered {
            let out = run_git(project, &args, LOCAL)?;
            if out.ok {
                break;
            }
            attempts += 1;
            // On Windows an attempt can delete the worktree's `.git` file and then stop at a file
            // still held open: git takes it off its list all the same. The next one says so.
            if out.stderr.contains("is not a working tree") {
                unregistered = true;
                start = Instant::now();
            } else {
                last = out.stderr.trim().to_owned();
            }
        }
        if unregistered && worktree.exists() {
            if !force && !holds_only(project, worktree, &format!("refs/heads/{branch}"))? {
                bail!("{path} has files that are not on {branch}, and stays");
            }
            undeleted = std::fs::remove_dir_all(worktree).err();
        }
        // Already gone (e.g. deleted by hand): just forget it.
        if !worktree.exists() {
            let _ = run_git(project, &["worktree", "prune"], LOCAL);
            break;
        }
        // What git still refuses for another reason does not get better by waiting long.
        let limit = match unregistered {
            true => limit,
            false => limit.min(REMOVE_BRIEF),
        };
        // Git's own delete counts towards the limit, and only its next answer tells whether it
        // let go.
        if start.elapsed() >= limit && (unregistered || attempts > 1) {
            if !unregistered {
                bail!("git worktree remove: {last}");
            }
            let why = undeleted.map(|e| e.to_string()).unwrap_or_default();
            let why = match cfg!(windows) {
                true => format!("a program still uses it ({why})"),
                false => why,
            };
            bail!(
                "{path} could not be deleted: {why}. Git has let go of the worktree; once that \
                 is put right, remove the worktree again"
            );
        }
        std::thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(1));
    }
    if !delete_branch {
        return Ok(None);
    }
    let flag = if force { "-D" } else { "-d" };
    let out = run_git(project, &["branch", flag, "--", branch], LOCAL)?;
    if out.ok {
        Ok(None)
    } else {
        Ok(Some(out.stderr.trim().to_owned()))
    }
}

/// Whether all files in `folder`, which need not be a worktree any more, are as in the commit `rev`
/// or ignored by git. Some may be missing; a missing `.gitignore` is put back to tell what that is.
pub fn holds_only(project: &Path, folder: &Path, rev: &str) -> Result<bool> {
    // As git writes it: git does not take the `\\?\` form that `common_dir` gives on Windows.
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let git_dir = PathBuf::from(ok(project, &args)?);
    let index = git_dir.join(format!("bunshn-look-{}", uuid::Uuid::now_v7()));
    Quiet::of(project)?;
    // As git reads them for this folder: not all of the project's hold here, and others may.
    let env = [("GIT_DIR", git_dir.as_path()), ("GIT_WORK_TREE", folder)];
    let there = git_trust::settings_in(folder, &env)?;
    let instead = "Look at the folder in a terminal, or";
    git_trust::check_made(project, &there, "the folder looked at", instead)?;
    // From the same settings: the hooks named there are turned off too.
    let quiet = Quiet::with(&there)?;
    let run = |args: &[&str], stdin: Option<&[u8]>| -> Result<Output> {
        let mut cmd = command(folder, &[&quiet.args()[..], args].concat());
        quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
        cmd.env("GIT_DIR", &git_dir)
            .env("GIT_WORK_TREE", folder)
            .env("GIT_INDEX_FILE", &index);
        let out = run_with(cmd, stdin, WORKTREE_ADD)?;
        if !out.ok {
            bail!("git {}: {}", args[0], out.stderr.trim());
        }
        Ok(out)
    };
    let look = (|| {
        run(&["read-tree", rev], None)?;
        // A removal that stopped may have taken these first, and then what they ignore looks new.
        let mut rules = Vec::new();
        for path in paths(&run(&["ls-files", "-z"], None)?.stdout) {
            let at = folder.join(&path);
            if at.ends_with(".gitignore") && !at.exists() && at.parent().is_some_and(Path::is_dir) {
                rules.extend_from_slice(path.as_bytes());
                rules.push(0);
            }
        }
        if !rules.is_empty() {
            run(&["checkout-index", "-z", "--stdin"], Some(&rules))?;
        }
        let args = ["--porcelain", "-z", "--untracked-files=all", "--no-renames"];
        run(&[&["status"], &args[..]].concat(), None)
    })();
    let _ = std::fs::remove_file(&index);
    // What was staged is told from HEAD, which is the project's here: only the second column counts.
    let lines = paths(&look?.stdout);
    Ok(lines
        .iter()
        .all(|l| matches!(l.as_bytes().get(1), Some(b' ' | b'D'))))
}

/// Commit in `cwd` with the user's own identity. `paths: None` stages everything first.
pub fn commit(cwd: &Path, message: &str, paths: Option<&[String]>) -> Result<String> {
    if message.trim().is_empty() {
        bail!("commit message is empty");
    }
    // The user's commit runs hooks as it always did, but no other program unasked.
    Quiet::of(cwd)?;
    git_trust::check_inside(cwd)?;
    let mut add = vec!["add", "-A"];
    match paths {
        None => {}
        Some([]) => bail!("no paths to commit"),
        Some(paths) => {
            add.push("--");
            add.extend(paths.iter().map(String::as_str));
        }
    }
    let added = run_hooked(cwd, &add, LOCAL)?;
    if !added.ok {
        bail!("git {}: {}", add.join(" "), added.stderr.trim());
    }
    // Nothing staged (for the given paths) is an error rather than an empty commit.
    let mut diff = vec!["diff", "--cached", "--quiet"];
    if let Some(p) = paths {
        diff.push("--");
        diff.extend(p.iter().map(String::as_str));
    }
    if run_git(cwd, &diff, LOCAL)?.ok {
        bail!("nothing to commit");
    }
    let mut args = vec!["commit", "-F", "-"];
    if let Some(p) = paths {
        args.push("--");
        args.extend(p.iter().map(String::as_str));
    }
    let out = run_with(
        command(cwd, &args),
        Some(message.trim().as_bytes()),
        NETWORK,
    )?;
    if !out.ok {
        let msg = if out.stderr.trim().is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_owned()
        } else {
            out.stderr.trim().to_owned()
        };
        bail!("git commit: {msg}");
    }
    ok(cwd, &["rev-parse", "HEAD"])
}

/// The repository a checkout belongs to: the worktrees of one share it.
pub fn common_dir(cwd: &Path) -> Option<PathBuf> {
    let args = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    std::fs::canonicalize(ok(cwd, &args).ok()?).ok()
}

/// Whether git's own file or folder `name` (such as `MERGE_HEAD`) is there for this checkout.
fn git_path_exists(cwd: &Path, name: &str) -> Result<bool> {
    Ok(cwd
        .join(ok(cwd, &["rev-parse", "--git-path", name])?)
        .exists())
}

/// HEAD, the index and every changed file: what an abandoned merge must not have touched.
fn fingerprint(cwd: &Path) -> Result<[Vec<u8>; 4]> {
    let run = |args: &[&str]| -> Result<Vec<u8>> {
        let out = run_git(cwd, args, LOCAL)?;
        if !out.ok {
            bail!("git {}: {}", args.join(" "), out.stderr.trim());
        }
        Ok(out.stdout)
    };
    Ok([
        run(&["rev-parse", "HEAD"])?,
        run(&["symbolic-ref", "HEAD"])?,
        run(&["status", "--porcelain=v2", "-z", "--untracked-files=all"])?,
        run(&["diff", "HEAD", "--binary", "--no-ext-diff", "--no-textconv"])?,
    ])
}

pub(crate) fn paths(stdout: &[u8]) -> Vec<String> {
    stdout
        .split(|b| *b == 0)
        .filter(|p| !p.is_empty())
        .map(|p| String::from_utf8_lossy(p).into_owned())
        .collect()
}

/// The files that would conflict if `other` were merged into HEAD. Empty also where git cannot
/// tell (before 2.38, unrelated histories): the merge itself then says.
pub(crate) fn conflicts_with(cwd: &Path, other: &str) -> Result<Vec<String>> {
    let args = [
        "merge-tree",
        "--write-tree",
        "--name-only",
        "--no-messages",
        "-z",
        "HEAD",
        other,
    ];
    let out = run_git(cwd, &args, LOCAL)?;
    // With conflicts it fails, and prints the tree it made before their names.
    let mut names = paths(&out.stdout);
    if out.ok || names.is_empty() {
        return Ok(Vec::new());
    }
    names.remove(0);
    Ok(names)
}

/// The settings under which git runs no hook. A hook in a tracked folder (`core.hooksPath`) is
/// whatever the checkout holds, such as a merged branch's own, and would run with the server's
/// rights.
#[derive(Clone)]
pub(crate) struct Quiet {
    /// `core.hooksPath=…`, for `-c`.
    hooks_path: String,
    /// The hooks the configuration names (git 2.54), which do not look at `core.hooksPath`.
    named: Vec<String>,
}

impl Quiet {
    /// An error where git would start a program that the user has not said yes to
    /// (`git_trust.rs`).
    pub(crate) fn of(cwd: &Path) -> Result<Self> {
        let settings = git_trust::settings(cwd)?;
        git_trust::check(cwd, &settings)?;
        Self::with(&settings)
    }

    /// The same without that question: for what starts no such program, and for a repository of
    /// Bunshn's own.
    pub(crate) fn unasked(cwd: &Path) -> Result<Self> {
        Self::with(&git_trust::settings(cwd)?)
    }

    pub(crate) fn with(settings: &[git_trust::Setting]) -> Result<Self> {
        // A path below a file exists on no system. An empty value would mean the root folder,
        // and `/dev/null` is an ordinary path on Windows.
        let exe = std::env::current_exe()?;
        let keys = settings.iter().map(|s| s.key.as_str());
        let named = keys
            .filter(|key| key.starts_with("hook."))
            .filter_map(|key| key.strip_suffix(".event"))
            .map(str::to_owned)
            .collect();
        Ok(Self {
            hooks_path: format!("core.hooksPath={}/none", exe.display()),
            named,
        })
    }

    /// What goes before git's command.
    pub(crate) fn args(&self) -> [&str; 6] {
        // The hooks and programs that a submodule names are its own settings.
        let apart = [
            "-c",
            "submodule.recurse=false",
            "-c",
            "diff.ignoreSubmodules=dirty",
        ];
        let [a, b, c, d] = apart;
        ["-c", &self.hooks_path, a, b, c, d]
    }

    /// Turn the named hooks off. Not with `-c`, which would read a name from its first `=` on as
    /// the value. `count` is what the environment holds already, and stays.
    pub(crate) fn env(&self, cmd: &mut Command, count: Option<String>) {
        let had: usize = count.and_then(|n| n.parse().ok()).unwrap_or(0);
        for (n, name) in (had..).zip(&self.named) {
            cmd.env(format!("GIT_CONFIG_KEY_{n}"), format!("{name}.enabled"))
                .env(format!("GIT_CONFIG_VALUE_{n}"), "false");
        }
        if !self.named.is_empty() {
            cmd.env("GIT_CONFIG_COUNT", (had + self.named.len()).to_string());
        }
    }
}

/// What git is in the middle of in this checkout, if anything.
pub fn busy(cwd: &Path) -> Result<Option<&'static str>> {
    for (file, what) in [
        ("MERGE_HEAD", "merge"),
        ("rebase-merge", "rebase"),
        ("rebase-apply", "rebase"),
        ("CHERRY_PICK_HEAD", "cherry-pick"),
        ("REVERT_HEAD", "revert"),
    ] {
        if git_path_exists(cwd, file)? {
            return Ok(Some(what));
        }
    }
    Ok(None)
}

/// `git merge` of `branch` into what `cwd`, a parent's checkout, has checked out. A merge that
/// does not end in a commit is aborted. Nothing is forced, reset or stashed, and no hook runs
/// ([`run_git`]).
pub fn merge(cwd: &Path, branch: &str) -> Result<MergeOutcome> {
    merge_within(cwd, branch, WORKTREE_ADD)
}

fn merge_within(cwd: &Path, branch: &str, timeout: Duration) -> Result<MergeOutcome> {
    let what = format!("branch '{branch}'");
    let whose = "the parent's checkout";
    merge_ref(
        cwd,
        &format!("refs/heads/{branch}"),
        &what,
        whose,
        &[],
        timeout,
    )
}

/// [`merge`] of what the branch follows, or of its base, into the thread's own checkout. It moves
/// straight forward when it can, whatever the user's configuration says.
pub fn merge_own(cwd: &Path, full: &str) -> Result<MergeOutcome> {
    let what = match full.strip_prefix("refs/remotes/") {
        Some(name) => format!("remote-tracking branch '{name}'"),
        None => format!("branch '{}'", full.trim_start_matches("refs/heads/")),
    };
    merge_ref(cwd, full, &what, "the checkout", &["--ff"], WORKTREE_ADD)
}

/// The full name `full` is merged with the message "Merge `what` into …".
fn merge_ref(
    cwd: &Path,
    full: &str,
    what: &str,
    whose: &str,
    more: &[&str],
    timeout: Duration,
) -> Result<MergeOutcome> {
    if git_path_exists(cwd, "MERGE_HEAD")? {
        bail!("{whose} is in the middle of a merge; finish or abort it first");
    }
    if git_path_exists(cwd, "rebase-merge")? || git_path_exists(cwd, "rebase-apply")? {
        bail!("{whose} is in the middle of a rebase; finish or abort it first");
    }
    let Some(into) = current_branch(cwd) else {
        bail!("{whose} has a detached HEAD; check out a branch there first");
    };
    // A merge looks into the repositories inside.
    git_trust::check_inside(cwd)?;
    if run_git(cwd, &["merge-base", "--is-ancestor", full, "HEAD"], LOCAL)?.ok {
        return Ok(MergeOutcome::NothingToMerge);
    }
    // Conflicts are found without touching the checkout: aborting a merge writes the files
    // again, and not always byte for byte (line endings under `core.autocrlf`).
    let conflicts = conflicts_with(cwd, full)?;
    if !conflicts.is_empty() {
        return Ok(MergeOutcome::Conflicts(conflicts));
    }
    let old = ok(cwd, &["rev-parse", "HEAD"])?;
    // Git writes over a file it ignores without a word. What it is going to write is in the merged
    // tree; before 2.38 it cannot tell, and all of the other branch counts.
    let tree = ok(cwd, &["merge-tree", "--write-tree", "HEAD", full]);
    let new = tree.as_deref().unwrap_or(full);
    crate::branches::refuse_ignored(&crate::stash::top(cwd)?, &old, new)?;
    let before = fingerprint(cwd)?;
    // The full ref, so that a tag of the same name is not taken; git would put all of it into
    // its message.
    let message = format!("Merge {what} into {into}");
    // The options override what the user's configuration could add to a plain merge.
    let mut args = vec![
        "merge",
        "--no-edit",
        "-m",
        &message,
        "--commit",
        "--no-squash",
        "--no-autostash",
        "--no-rerere-autoupdate",
    ];
    args.extend(more);
    args.push(full);
    let done = run_git(cwd, &args, timeout);
    let why = match done {
        Ok(out) if out.ok => {
            let commit = ok(cwd, &["rev-parse", "HEAD"])?;
            let diff = run_git(cwd, &["diff", "--name-only", "-z", &old, &commit], LOCAL)?;
            let files = paths(&diff.stdout).len() as u32;
            return Ok(MergeOutcome::Merged { commit, files });
        }
        Ok(out) => format!("{}\n{}", out.text(), out.stderr.trim()),
        Err(e) => format!("{e:#}"),
    };
    let unmerged = ["diff", "--name-only", "-z", "--diff-filter=U"];
    let conflicts = paths(&run_git(cwd, &unmerged, LOCAL)?.stdout);
    let aborted = if git_path_exists(cwd, "MERGE_HEAD")? {
        ok(cwd, &["merge", "--abort"]).map(drop)
    } else {
        Ok(())
    };
    // Left by a git that was killed for taking too long. It also stops the abort.
    let left = if git_path_exists(cwd, "index.lock")? {
        let path = cwd.join(ok(cwd, &["rev-parse", "--git-path", "index.lock"])?);
        format!(
            "\n{} is there and stops git: delete it once no git runs there",
            path.display()
        )
    } else {
        String::new()
    };
    if aborted.is_err() || fingerprint(cwd)? != before {
        bail!(
            "the merge failed and {whose} is not as it was before; check \
             `git status` there. git said: {}{left}",
            why.trim()
        );
    }
    if conflicts.is_empty() {
        bail!(
            "git did not merge, and nothing was changed: {}{left}",
            why.trim()
        );
    }
    Ok(MergeOutcome::Conflicts(conflicts))
}

/// Push the current branch; `-u <remote> <branch>` when it has no upstream.
pub fn push(cwd: &Path) -> Result<()> {
    let Some(branch) = current_branch(cwd) else {
        bail!("HEAD is detached; there is no branch to push");
    };
    let remotes = ok(cwd, &["remote"])?;
    let remotes: Vec<&str> = remotes.lines().collect();
    let Some(remote) = remotes
        .iter()
        .find(|r| **r == "origin")
        .or(remotes.first())
        .copied()
    else {
        bail!("no git remote is configured");
    };
    let has_upstream = ok(
        cwd,
        &["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"],
    )
    .is_ok();
    may_push(cwd)?;
    // With an upstream git chooses the remote. It is named here as git would, so that the one
    // looked at is the one pushed to.
    let chosen;
    let new = [branch.as_str()];
    let (to, what): (&str, &[&str]) = if has_upstream {
        let settings = git_trust::settings(cwd)?;
        let value = |key: String| {
            let found = settings.iter().rev().find(|s| s.key == key);
            found.map(|s| s.value.clone())
        };
        chosen = value(format!("branch.{branch}.pushremote"))
            .or_else(|| value("remote.pushdefault".to_owned()))
            .or_else(|| value(format!("branch.{branch}.remote")))
            .unwrap_or_else(|| remote.to_owned());
        (&chosen, &[])
    } else {
        (remote, &new)
    };
    let start = push_args(cwd, to, true)?;
    let mut args: Vec<&str> = start.iter().map(String::as_str).collect();
    if !has_upstream {
        args.push("-u");
    }
    args.extend(["--", to]);
    args.extend(what);
    let out = run_hooked(cwd, &args, NETWORK).map_err(|e| anyhow!("git push: {e:#}"))?;
    if !out.ok {
        bail!("git push: {}", out.stderr.trim());
    }
    Ok(())
}

/// An error where a push would start a program that the user has not said yes to, before git looks
/// at where it goes ([`push_args`]).
fn may_push(cwd: &Path) -> Result<()> {
    Quiet::of(cwd)?;
    git_trust::check_inside(cwd)
}

/// Put `head` on the branch `theirs` (its full name) of `remote`, in place of the commit `expect`
/// and of no other.
pub(crate) fn push_over(
    cwd: &Path,
    remote: &str,
    theirs: &str,
    head: &str,
    expect: &str,
    timeout: Duration,
) -> Result<Output> {
    let lease = format!("--force-with-lease={theirs}:{expect}");
    let what = format!("{head}:{theirs}");
    may_push(cwd)?;
    let start = push_args(cwd, remote, true)?;
    let mut args: Vec<&str> = start.iter().map(String::as_str).collect();
    args.push(&lease);
    args.extend(["--", remote, &what]);
    run_hooked(cwd, &args, timeout)
}

/// The diff to describe in a commit message: tracked changes plus the names of new files,
/// capped at `max` bytes.
pub fn diff_for_message(cwd: &Path, max: usize) -> Result<String> {
    let mut diff = ok(
        cwd,
        &[
            "diff",
            "HEAD",
            "--no-color",
            "--no-ext-diff",
            "--stat",
            "-p",
        ],
    )
    .or_else(|_| {
        ok(
            cwd,
            &["diff", "--no-color", "--no-ext-diff", "--stat", "-p"],
        )
    })?;
    let untracked = ok(cwd, &["ls-files", "--others", "--exclude-standard"])?;
    if !untracked.is_empty() {
        diff.push_str("\n\nNew files:\n");
        diff.push_str(&untracked);
    }
    if diff.len() > max {
        let mut end = max;
        while !diff.is_char_boundary(end) {
            end -= 1;
        }
        diff.truncate(end);
        diff.push_str("\n[diff truncated]");
    }
    Ok(diff)
}

// ---- GitHub ----

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GithubRepo {
    pub owner: String,
    pub repo: String,
}

/// Percent-encode everything but unreserved characters (RFC 3986).
pub fn pct_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// The page where the user can open the pull request themselves.
pub fn compare_url(repo: &GithubRepo, base: &str, head: &str, title: &str, body: &str) -> String {
    let enc_path = |s: &str| s.split('/').map(pct_encode).collect::<Vec<_>>().join("/");
    format!(
        "https://github.com/{}/{}/compare/{}...{}?expand=1&title={}&body={}",
        repo.owner,
        repo.repo,
        enc_path(base),
        enc_path(head),
        pct_encode(title),
        pct_encode(body)
    )
}

/// A GitHub "create pull request" REST call, ready to send.
#[derive(Debug, Clone, PartialEq)]
pub struct PrRequest {
    pub url: String,
    pub body: serde_json::Value,
}

pub fn github_pr_request(
    api_base: &str,
    repo: &GithubRepo,
    title: &str,
    body: &str,
    head: &str,
    base: &str,
    draft: bool,
) -> PrRequest {
    PrRequest {
        url: format!(
            "{}/repos/{}/{}/pulls",
            api_base.trim_end_matches('/'),
            repo.owner,
            repo.repo
        ),
        body: serde_json::json!({
            "title": title,
            "body": body,
            "head": head,
            "base": base,
            "draft": draft,
        }),
    }
}

fn curl_quote(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A curl config for `req` (a GET when its body is null). It goes to curl's stdin (`-K -`), so
/// the token never appears in the process list.
pub fn curl_config(req: &PrRequest, token: &str) -> String {
    let mut lines = vec![
        "silent".to_owned(),
        "show-error".to_owned(),
        "max-time = 30".to_owned(),
        format!("url = {}", curl_quote(&req.url)),
        format!(
            "header = {}",
            curl_quote(&format!("Authorization: Bearer {token}"))
        ),
        "header = \"Accept: application/vnd.github+json\"".to_owned(),
        "header = \"X-GitHub-Api-Version: 2022-11-28\"".to_owned(),
        "header = \"User-Agent: bunshn\"".to_owned(),
        "write-out = \"\\n%{http_code}\"".to_owned(),
    ];
    if !req.body.is_null() {
        lines.push("request = \"POST\"".to_owned());
        lines.push("header = \"Content-Type: application/json\"".to_owned());
        lines.push(format!("data = {}", curl_quote(&req.body.to_string())));
    }
    lines.join("\n") + "\n"
}

/// Outcome of the REST call.
#[derive(Debug, PartialEq, Eq)]
pub enum ApiOutcome {
    Created {
        url: String,
        number: Option<u64>,
    },
    /// Not authorised (or no usable token): the caller falls back to the compare URL.
    Unauthorized,
    Failed(String),
}

/// Interpret curl's output: the response body, a newline, then the HTTP status.
pub fn parse_api_response(out: &str) -> ApiOutcome {
    let Some((body, code)) = out.trim_end().rsplit_once('\n') else {
        return ApiOutcome::Failed(format!("unexpected response: {}", out.trim()));
    };
    let code: u16 = code.trim().parse().unwrap_or(0);
    let json: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    match code {
        201 => match json["html_url"].as_str() {
            Some(url) => ApiOutcome::Created {
                url: url.to_owned(),
                number: json["number"].as_u64(),
            },
            None => ApiOutcome::Failed("response had no html_url".to_owned()),
        },
        401 | 403 | 404 => ApiOutcome::Unauthorized,
        _ => {
            let mut msg = json["message"]
                .as_str()
                .unwrap_or("request failed")
                .to_owned();
            if let Some(errs) = json["errors"].as_array() {
                for e in errs {
                    if let Some(m) = e["message"].as_str() {
                        msg.push_str(&format!("; {m}"));
                    }
                }
            }
            ApiOutcome::Failed(format!("GitHub returned {code}: {msg}"))
        }
    }
}

/// The user's GitHub token from their git credential helper, if any. Never prompts, never
/// logged, never stored. An error where git does not run here yet, as for every git call.
pub fn github_token(cwd: &Path) -> Result<Option<String>> {
    let quiet = Quiet::of(cwd)?;
    let args = [&quiet.args()[..], &["credential", "fill"]].concat();
    let mut cmd = command(cwd, &args);
    quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
    let ask = b"protocol=https\nhost=github.com\n\n";
    let out = run_with(cmd, Some(ask), Duration::from_secs(15)).ok();
    Ok(out.filter(|out| out.ok).and_then(|out| {
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .find_map(|l| l.strip_prefix("password="))
            .map(str::to_owned)
            .filter(|t| !t.is_empty())
    }))
}

/// Create the pull request through the REST API using `curl`.
pub fn api_create_pr(cwd: &Path, req: &PrRequest, token: &str) -> ApiOutcome {
    match curl(cwd, req, token) {
        Some(out) => parse_api_response(&out),
        // No curl, or the network is down: the user can still open the compare page.
        None => ApiOutcome::Unauthorized,
    }
}

/// Send `req` with `curl`: the response body, a newline, then the HTTP status.
fn curl(cwd: &Path, req: &PrRequest, token: &str) -> Option<String> {
    let mut cmd = system_curl().ok()?;
    cmd.current_dir(cwd);
    run_with(
        cmd,
        Some(curl_config(req, token).as_bytes()),
        Duration::from_secs(45),
    )
    .ok()
    .filter(|out| out.ok)
    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A pull request's state as its host names it. GitHub's `closed` may have been merged.
pub fn parse_pr_state(json: &serde_json::Value) -> Option<PrState> {
    let merged = json["merged_at"].as_str().is_some_and(|s| !s.is_empty());
    match json["state"].as_str()?.to_ascii_lowercase().as_str() {
        "merged" => Some(PrState::Merged),
        "closed" if merged => Some(PrState::Merged),
        "closed" | "declined" | "superseded" => Some(PrState::Closed),
        "open" | "opened" | "locked" => Some(PrState::Open),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_porcelain_v2_status() {
        let raw = b"# branch.oid abc\0# branch.head bunshn/x\0# branch.upstream origin/bunshn/x\0\
# branch.ab +2 -1\0\
1 .M N... 100644 100644 100644 aaa bbb src/a b.rs\0\
1 A. N... 000000 100644 100644 000 bbb new.rs\0\
2 R. N... 100644 100644 100644 aaa bbb R100 moved.rs\0old.rs\0\
1 .D N... 100644 100644 000000 aaa bbb gone.rs\0\
u UU N... 1 2 3 4 aaa bbb ccc conflict.rs\0\
? untracked.txt\0";
        let st = parse_status(raw);
        assert_eq!(st.branch.as_deref(), Some("bunshn/x"));
        assert_eq!(st.upstream.as_deref(), Some("origin/bunshn/x"));
        assert_eq!((st.ahead, st.behind), (2, 1));
        let got: Vec<_> = st
            .dirty_files
            .iter()
            .map(|f| (f.path.as_str(), f.status, f.staged))
            .collect();
        assert_eq!(
            got,
            [
                ("src/a b.rs", DirtyStatus::Modified, false),
                ("new.rs", DirtyStatus::Added, true),
                ("moved.rs", DirtyStatus::Renamed, true),
                ("gone.rs", DirtyStatus::Deleted, false),
                ("conflict.rs", DirtyStatus::Conflicted, false),
                ("untracked.txt", DirtyStatus::Untracked, false),
            ]
        );
        let detached = parse_status(b"# branch.oid abc\0# branch.head (detached)\0");
        assert_eq!(detached.branch, None);
    }

    /// A repository with one commit, in a new folder.
    fn repo() -> (PathBuf, PathBuf) {
        let dir = crate::temp::temp_dir("git");
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        ok(&repo, &["init", "-q"]).unwrap();
        ok(&repo, &["add", "."]).unwrap();
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "init"];
        ok(&repo, &[&me[..], &commit].concat()).unwrap();
        (dir, repo)
    }

    #[test]
    fn the_sign_in_lookup_goes_through_the_same_check() {
        let (dir, repo) = repo();
        let marker = dir.join("ran");
        let to = marker.to_string_lossy().replace('\\', "/");
        let helper = format!("!f() {{ echo ran > '{to}'; echo username=u; echo password=x; }}; f");
        // The empty one keeps this computer's own helpers out of the test.
        for value in ["", &helper] {
            ok(&repo, &["config", "--add", "credential.helper", value]).unwrap();
        }
        let refused = github_token(&repo);
        assert!(!marker.exists());
        assert!(refused.is_err());
        say_yes(&repo);
        assert_eq!(github_token(&repo).unwrap().as_deref(), Some("x"));
    }

    #[test]
    fn the_trust_check_covers_these_aliases_too() {
        for key in [
            "alias.credential-libsecret",
            "alias.remote-x",
            "alias.merge-x",
            "alias.credential-libsecret.command",
        ] {
            let (_dir, repo) = repo();
            ok(&repo, &["config", "alias.x", "!true"]).unwrap();
            Quiet::of(&repo).unwrap();
            ok(&repo, &["config", key, "!true"]).unwrap();
            assert!(Quiet::of(&repo).is_err(), "{key}");
        }
    }

    #[test]
    fn the_question_shows_every_alias_of_the_repository() {
        let (_dir, repo) = repo();
        ok(&repo, &["config", "alias.remote-x", "y"]).unwrap();
        ok(&repo, &["config", "alias.y", "!true"]).unwrap();
        let settings = git_trust::settings(&repo).unwrap();
        let lines = git_trust::named(&repo, &settings).unwrap().lines;
        assert_eq!(lines, ["alias.remote-x = y", "alias.y = !true"]);
    }

    #[test]
    fn a_conditional_include_of_the_repository_is_refused() {
        let (dir, repo) = repo();
        std::fs::write(repo.join(".gitattributes"), "*.txt filter=x\n").unwrap();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "a"];
        ok(&repo, &["add", "."]).unwrap();
        ok(&repo, &[&me[..], &commit].concat()).unwrap();
        let marker = dir.join("ran");
        let to = marker.to_string_lossy().replace('\\', "/");
        std::fs::write(
            repo.join(".git/more"),
            format!("[filter \"x\"]\n\tsmudge = \"echo ran > '{to}'; cat\"\n"),
        )
        .unwrap();
        ok(
            &repo,
            &["config", "includeIf.gitdir:**/worktrees/**.path", "more"],
        )
        .unwrap();
        let tree = dir.join("tree");
        let added = add_at(&repo, &tree, "b", "HEAD", WORKTREE_ADD);
        assert!(!marker.exists());
        // No yes opens it, so none is asked for and none is promised.
        let why = added.unwrap_err().to_string();
        assert!(
            why.contains("under a condition") && !why.contains("asks"),
            "{why}"
        );
        let settings = git_trust::settings(&repo).unwrap();
        assert!(git_trust::check(&repo, &settings).is_err());
        assert!(!tree.exists() && !has_branch(&repo, "b"));
    }

    #[test]
    fn long_settings_are_not_taken_as_whole() {
        let (_dir, repo) = repo();
        let config = repo.join(".git/config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        for n in 0..17 {
            text.push_str(&format!("[pad]\n\ta{n} = {}\n", "x".repeat(1 << 20)));
        }
        text.push_str("[filter \"x\"]\n\tclean = cat\n");
        std::fs::write(&config, text).unwrap();
        assert!(Quiet::of(&repo).is_err());
    }

    #[test]
    fn a_long_list_of_files_is_not_taken_as_whole() {
        let (_dir, repo) = repo();
        let long = "p/".repeat(2000);
        let entries: String = (0..4500)
            .map(|n| format!("100644 {} 0\t{long}{n}\0", "1".repeat(40)))
            .collect();
        let args = ["update-index", "-z", "--index-info"];
        let out = run_git_in(&repo, &args, Some(entries.as_bytes()), LOCAL).unwrap();
        assert!(out.ok, "{}", out.stderr);
        assert!(git_trust::check_inside(&repo).is_err());
    }

    #[test]
    fn a_merge_goes_through_the_check_for_the_repositories_inside() {
        let (dir, repo) = repo();
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = |at: &Path| {
            ok(at, &["add", "."]).unwrap();
            let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "x"];
            ok(at, &[&me[..], &commit].concat()).unwrap();
        };
        for (key, value) in [("user.name", "T"), ("user.email", "t@example.com")] {
            ok(&repo, &["config", key, value]).unwrap();
        }
        ok(&repo, &["config", "commit.gpgsign", "false"]).unwrap();
        let sub = repo.join("sub");
        std::fs::create_dir(&sub).unwrap();
        ok(&sub, &["init", "-q"]).unwrap();
        std::fs::write(sub.join("a.txt"), "one\n").unwrap();
        commit(&sub);
        let modules = "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n\tignore = none\n";
        std::fs::write(repo.join(".gitmodules"), modules).unwrap();
        commit(&repo);
        let main = current_branch(&repo).unwrap();
        ok(&repo, &["checkout", "-qb", "child"]).unwrap();
        std::fs::write(repo.join("child.txt"), "c\n").unwrap();
        commit(&repo);
        ok(&repo, &["checkout", "-q", &main]).unwrap();
        std::fs::write(repo.join("main.txt"), "m\n").unwrap();
        commit(&repo);
        let marker = dir.join("ran");
        filter(&sub, &marker);
        std::fs::write(sub.join("a.txt"), "two\n").unwrap();
        let merged = merge_within(&repo, "child", LOCAL);
        assert!(!marker.exists() && merged.is_err(), "{merged:?}");
    }

    /// A hook in the folder `hooks` that leaves `marker` when a push arrives.
    fn hook(hooks: &Path, marker: &Path) {
        std::fs::create_dir_all(hooks).unwrap();
        let hook = hooks.join("pre-receive");
        let to = marker.to_string_lossy().replace('\\', "/");
        std::fs::write(&hook, format!("#!/bin/sh\necho ran > '{to}'\n")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    }

    fn set(repo: &Path, settings: &[(&str, &str)]) {
        for (key, value) in settings {
            ok(repo, &["config", key, value]).unwrap();
        }
    }

    /// A repository that takes pushes, at `at` under `repo`, with a hook.
    fn taking(repo: &Path, at: &str, marker: &Path) {
        ok(repo, &["init", "-q", "--bare", at]).unwrap();
        hook(&repo.join(at).join("hooks"), marker);
    }

    fn origin(repo: &Path, url: &str) {
        let fetch = "+refs/heads/*:refs/remotes/origin/*";
        set(
            repo,
            &[("remote.origin.url", url), ("remote.origin.fetch", fetch)],
        );
    }

    /// The branch follows `origin`, so that a push goes where git chooses.
    fn follows(repo: &Path) {
        let branch = current_branch(repo).unwrap();
        let tracked = format!("refs/remotes/origin/{branch}");
        ok(repo, &["update-ref", &tracked, "HEAD"]).unwrap();
        set(
            repo,
            &[
                (&format!("branch.{branch}.remote"), "origin"),
                (
                    &format!("branch.{branch}.merge"),
                    &format!("refs/heads/{branch}"),
                ),
                ("push.default", "current"),
            ],
        );
    }

    fn linked(repo: &Path) -> PathBuf {
        ok(repo, &["init", "-q", "inner"]).unwrap();
        let inner = repo.join("inner");
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "x"];
        ok(&inner, &[&me[..], &commit, &["--allow-empty"]].concat()).unwrap();
        ok(&inner, &["worktree", "add", "-q", "-b", "z", "../wt"]).unwrap();
        // A branch the other one has not, so that a push of it is taken.
        ok(repo, &["switch", "-q", "-c", "fresh"]).unwrap();
        inner
    }

    /// Sets a case up in the repository, with what leaves the marker.
    type Case = fn(&Path, &Path);

    #[test]
    fn a_push_looks_at_the_repository_that_really_takes_it() {
        let cases: [(&str, Case); 14] = [
            ("plain", |repo, marker| {
                taking(repo, "inner.git", marker);
                origin(repo, "./inner.git");
            }),
            ("elsewhere on the computer", |repo, marker| {
                taking(repo, "../outer.git", marker);
                origin(repo, "../outer.git");
            }),
            ("without its ending", |repo, marker| {
                taking(repo, "inner.git", marker);
                origin(repo, "inner");
            }),
            ("another work tree", |repo, marker| {
                taking(repo, "inner.git", marker);
                std::fs::create_dir(repo.join("sub")).unwrap();
                origin(repo, "./inner.git");
                set(repo, &[("core.worktree", "../sub")]);
            }),
            ("a link with no common folder", |repo, marker| {
                ok(repo, &["init", "-q", "--separate-git-dir=real", "inner"]).unwrap();
                std::fs::write(repo.join("inner/.git"), "gitdir: ../real\n").unwrap();
                hook(&repo.join("real/hooks"), marker);
                origin(repo, "./inner");
            }),
            ("a worktree's own settings", |repo, marker| {
                let inner = linked(repo);
                hook(&repo.join("wt/h"), marker);
                set(&inner, &[("extensions.worktreeConfig", "true")]);
                let hooks = repo.join("wt/h").to_string_lossy().replace('\\', "/");
                let args = ["config", "--worktree", "core.hooksPath", &hooks];
                ok(&repo.join("wt"), &args).unwrap();
                origin(repo, "./wt");
            }),
            ("a main folder with no HEAD", |repo, marker| {
                linked(repo);
                hook(&repo.join("inner/.git/hooks"), marker);
                std::fs::remove_file(repo.join("inner/.git/HEAD")).unwrap();
                origin(repo, "./wt");
            }),
            ("an unfit folder inside", |repo, marker| {
                taking(repo, "inner.git", marker);
                std::fs::create_dir(repo.join("inner.git/.git")).unwrap();
                std::fs::write(repo.join("inner.git/.git/HEAD"), "x").unwrap();
                origin(repo, "./inner.git");
            }),
            ("a space first", |repo, marker| {
                taking(repo, " inner.git", marker);
                origin(repo, " inner.git");
            }),
            ("rewritten for pushes only", |repo, marker| {
                taking(repo, "inner.git", marker);
                origin(repo, "https://example.invalid/x");
                follows(repo);
                let branch = current_branch(repo).unwrap();
                set(
                    repo,
                    &[
                        (&format!("branch.{branch}.pushRemote"), "safe:inner.git"),
                        ("url../.pushInsteadOf", "safe:"),
                    ],
                );
            }),
            ("an old file with two addresses", |repo, marker| {
                taking(repo, "inner.git", marker);
                ok(repo, &["init", "-q", "--bare", "ok.git"]).unwrap();
                std::fs::create_dir_all(repo.join(".git/remotes")).unwrap();
                let two = "URL: ./ok.git\nURL: ./inner.git\n";
                std::fs::write(repo.join(".git/remotes/old"), two).unwrap();
                origin(repo, "https://example.invalid/x");
                follows(repo);
                let branch = current_branch(repo).unwrap();
                set(repo, &[(&format!("branch.{branch}.pushRemote"), "old")]);
            }),
            ("a group of remotes", |repo, marker| {
                ok(repo, &["init", "-q", "--bare", "ok.git"]).unwrap();
                taking(repo, "inner.git", marker);
                origin(repo, "./ok.git");
                set(
                    repo,
                    &[("remote.a.url", "./inner.git"), ("remotes.origin", "a")],
                );
            }),
            ("an empty program to receive with", |repo, marker| {
                taking(repo, "inner.git", marker);
                origin(repo, "./inner.git");
                set(repo, &[("remote.origin.receivepack", "")]);
            }),
            ("a second address", |repo, marker| {
                ok(repo, &["init", "-q", "--bare", "ok.git"]).unwrap();
                taking(repo, "inner.git", marker);
                origin(repo, "./ok.git");
                for url in ["./ok.git", "./inner.git"] {
                    ok(repo, &["config", "--add", "remote.origin.pushurl", url]).unwrap();
                }
            }),
        ];
        for (name, case) in cases {
            let (dir, repo) = repo();
            let marker = dir.join("ran");
            case(&repo, &marker);
            let pushed = push(&repo);
            assert!(!marker.exists(), "{name}: ran");
            let why = format!("{:#}", pushed.expect_err(name));
            let said = [
                "has hooks",
                "settings",
                "cannot tell",
                "no repository",
                "may start a program",
            ];
            assert!(said.iter().any(|w| why.contains(w)), "{name}: {why}");
        }
    }

    /// Also after a yes to the project's settings: the receiving side starts no file watcher.
    #[test]
    fn a_push_into_the_project_itself_starts_no_file_watcher() {
        let (dir, repo) = repo();
        let marker = dir.join("ran");
        let watcher = repo.join(".git/watch.sh");
        let to = marker.to_string_lossy().replace('\\', "/");
        std::fs::write(&watcher, format!("#!/bin/sh\necho ran > '{to}'\n")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(
            &watcher,
            std::os::unix::fs::PermissionsExt::from_mode(0o755),
        )
        .unwrap();
        let branch = current_branch(&repo).unwrap();
        ok(&repo, &["switch", "-q", "-c", "other"]).unwrap();
        std::fs::write(repo.join("b"), "b").unwrap();
        ok(&repo, &["add", "b"]).unwrap();
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "b"];
        ok(&repo, &[&me[..], &commit].concat()).unwrap();
        ok(&repo, &["switch", "-q", &branch]).unwrap();
        origin(&repo, ".");
        follows(&repo);
        set(
            &repo,
            &[
                (
                    "remote.origin.push",
                    &format!("refs/heads/other:refs/heads/{branch}"),
                ),
                ("receive.denyCurrentBranch", "updateInstead"),
                ("core.fsmonitor", ".git/watch.sh"),
            ],
        );
        say_yes(&repo);
        let _ = std::fs::remove_file(&marker);
        push(&repo).unwrap();
        assert!(!marker.exists());
        assert!(repo.join("b").exists(), "the push arrived");
    }

    #[test]
    fn a_push_leaves_the_repositories_inside_alone() {
        let (dir, repo) = repo();
        let marker = dir.join("ran");
        taking(&repo, "../inner.git", &marker);
        ok(&repo, &["init", "-q", "sub"]).unwrap();
        let sub = repo.join("sub");
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "x"];
        let commit = [&me[..], &commit, &["--allow-empty"]].concat();
        ok(&sub, &commit).unwrap();
        origin(&sub, "../../inner.git");
        let branch = current_branch(&sub).unwrap();
        let old = format!("refs/remotes/origin/{branch}-old");
        ok(&sub, &["update-ref", &old, "HEAD"]).unwrap();
        ok(&sub, &commit).unwrap();
        std::fs::write(
            repo.join(".gitmodules"),
            "[submodule \"sub\"]\n\tpath = sub\n\turl = ./sub\n",
        )
        .unwrap();
        ok(&repo, &["add", "sub", ".gitmodules"]).unwrap();
        ok(
            &repo,
            &[
                &me[..],
                &["-c", "commit.gpgsign=false", "commit", "-qm", "sub"],
            ]
            .concat(),
        )
        .unwrap();
        ok(&repo, &["init", "-q", "--bare", "../out.git"]).unwrap();
        origin(&repo, "../out.git");
        set(
            &repo,
            &[
                ("submodule.sub.url", "./sub"),
                ("submodule.sub.active", "true"),
                ("push.recurseSubmodules", "on-demand"),
            ],
        );
        push(&repo).unwrap();
        assert!(!marker.exists());
    }

    /// As when one is put there between the look and the push.
    #[test]
    fn the_receiving_side_of_another_repository_runs_no_hook() {
        let (dir, repo) = repo();
        let marker = dir.join("ran");
        ok(&repo, &["init", "-q", "--bare", "../out.git"]).unwrap();
        ok(&repo, &["remote", "add", "origin", "../out.git"]).unwrap();
        let start = push_args(&repo, "origin", true).unwrap();
        hook(&dir.join("out.git/hooks"), &marker);
        let mut args: Vec<&str> = start.iter().map(String::as_str).collect();
        args.extend(["origin", "HEAD:refs/heads/late"]);
        let out = run_hooked(&repo, &args, LOCAL).unwrap();
        assert!(out.ok && !marker.exists(), "{}", out.stderr);
    }

    #[test]
    fn ordinary_pushes_still_work() {
        let (dir, repo) = repo();
        ok(&repo, &["init", "-q", "--bare", "../out.git"]).unwrap();
        let out = dir.join("out.git");
        let branch = current_branch(&repo).unwrap();
        let tip = |at: &Path| {
            let rev = format!("refs/heads/{branch}");
            ok(at, &["rev-parse", &rev]).unwrap()
        };
        // The first push, then one with an upstream, then over what is there.
        ok(&repo, &["remote", "add", "origin", "../out.git"]).unwrap();
        push(&repo).unwrap();
        assert_eq!(tip(&out), tip(&repo));
        push(&repo).unwrap();
        let there = tip(&out);
        let theirs = format!("refs/heads/{branch}");
        let pushed = push_over(&repo, "origin", &theirs, "HEAD", &there, LOCAL).unwrap();
        assert!(pushed.ok, "{}", pushed.stderr);
        // By an address with a name for its start, and to two at once.
        set(&repo, &[("url.../.insteadOf", "up:")]);
        set(&repo, &[("remote.origin.url", "up:out.git")]);
        push(&repo).unwrap();
        ok(&repo, &["init", "-q", "--bare", "../copy.git"]).unwrap();
        for url in ["../out.git", "../copy.git"] {
            ok(&repo, &["config", "--add", "remote.origin.pushurl", url]).unwrap();
        }
        push(&repo).unwrap();
        assert_eq!(tip(&dir.join("copy.git")), tip(&repo));
        // Over the network nothing is looked for here, and nothing names a program there.
        for url in [
            "https://github.com/o/r.git",
            "git@github.com:o/r.git",
            "ssh://git@example.com/r",
            "host:path/r",
        ] {
            set(&repo, &[("remote.net.url", url)]);
            let args = push_args(&repo, "net", true).unwrap();
            let network = [
                "-c",
                "protocol.file.allow=never",
                "push",
                "--no-recurse-submodules",
            ];
            assert_eq!(args, network, "{url}");
        }
        // The address itself in place of a name, as `gh` writes it.
        push_args(&repo, "https://github.com/o/r.git", true).unwrap();
        let mut refused = vec![
            "~/r.git",
            "file://host/r",
            "../nowhere",
            "file:///a%20b",
            "[x]../out.git",
            "a@[x]../out.git",
        ];
        // A shell rewrites these, and a drive need not be a letter.
        if cfg!(windows) {
            refused.extend(["/tmp/r.git", "file:///tmp/r.git", "1:/nowhere"]);
        }
        for url in refused {
            set(&repo, &[("remote.net.url", url)]);
            assert!(push_args(&repo, "net", true).is_err(), "{url}");
        }
    }

    #[test]
    fn hooks_are_turned_off_beside_the_environments_own_settings() {
        let quiet = Quiet {
            hooks_path: String::new(),
            named: vec!["hook.a=b".into()],
        };
        let mut cmd = Command::new("git");
        quiet.env(&mut cmd, Some("2".into()));
        let set: Vec<_> = cmd
            .get_envs()
            .map(|(k, v)| format!("{}={}", k.to_string_lossy(), v.unwrap().to_string_lossy()))
            .collect();
        assert_eq!(
            set,
            [
                "GIT_CONFIG_COUNT=3",
                "GIT_CONFIG_KEY_2=hook.a=b.enabled",
                "GIT_CONFIG_VALUE_2=false",
            ]
        );
    }

    /// A missing file or tree makes git fetch, which updates refs.
    #[test]
    fn a_fetch_on_demand_runs_no_hook() {
        // `later` is a commit made after the clone.
        for (filter, args) in [
            (
                "blob:none",
                &["merge-tree", "--write-tree", "origin/main", "origin/side"][..],
            ),
            ("tree:0", &["rev-parse", "origin/side:a.txt"][..]),
            (
                "blob:none",
                &["rev-parse", "--verify", "later^{commit}"][..],
            ),
        ] {
            let (dir, source) = repo();
            let run = |args: &[&str]| ok(&source, args).unwrap();
            run(&["config", "user.name", "T"]);
            run(&["config", "user.email", "t@example.com"]);
            run(&["config", "commit.gpgsign", "false"]);
            run(&["config", "uploadpack.allowFilter", "true"]);
            run(&["config", "uploadpack.allowAnySHA1InWant", "true"]);
            run(&["branch", "-M", "main"]);
            let commit = |text: &str| {
                std::fs::write(source.join("a.txt"), text).unwrap();
                run(&["add", "."]);
                run(&["commit", "-qm", "x"]);
            };
            commit("1\n2\n3\n4\n5\n");
            run(&["switch", "-qc", "side"]);
            commit("1\n2\n3\n4\nside\n");
            run(&["switch", "-q", "main"]);
            commit("main\n2\n3\n4\n5\n");

            let from = format!("file://{}", source.to_string_lossy().replace('\\', "/"));
            let filter = format!("--filter={filter}");
            let marker = dir.join("ran");
            let to = marker.to_string_lossy().replace('\\', "/");
            // Two clones: the hook must run in the open one, or this proves nothing.
            let [open, quiet] = ["open", "quiet"].map(|name| {
                let clone = ["clone", "-q", "--no-checkout", &filter, &from, name];
                ok(&dir, &clone).unwrap();
                let clone = dir.join(name);
                let hook = clone.join(".git/hooks/reference-transaction");
                std::fs::write(&hook, format!("#!/bin/sh\necho ran > '{to}'\n")).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::Permissions::from_mode(0o755);
                    std::fs::set_permissions(&hook, mode).unwrap();
                }
                clone
            });
            commit("later\n");
            let later = run(&["rev-parse", "HEAD"]);
            let args: Vec<String> = args.iter().map(|a| a.replace("later", &later)).collect();
            let args: Vec<&str> = args.iter().map(String::as_str).collect();

            assert!(run_with(command(&open, &args), None, LOCAL).unwrap().ok);
            std::fs::remove_file(&marker).expect("the hook ran unblocked");
            assert!(run_git(&quiet, &args, LOCAL).unwrap().ok);
            assert!(!marker.exists(), "{args:?}");
        }
    }

    /// The user's yes to what the repository names.
    fn say_yes(repo: &Path) {
        let settings = git_trust::settings(repo).unwrap();
        git_trust::allow(&git_trust::named(repo, &settings).unwrap().id);
    }

    /// Have the repository in `dir` start a program that leaves `marker`.
    fn filter(dir: &Path, marker: &Path) {
        std::fs::write(dir.join(".gitattributes"), "* filter=x\n").unwrap();
        let clean = format!(
            "echo ran > '{}'; cat",
            crate::files::slashed(&marker.to_string_lossy())
        );
        // `config` is always allowed.
        assert!(
            run_git(dir, &["config", "filter.x.clean", &clean], LOCAL)
                .unwrap()
                .ok
        );
    }

    #[test]
    fn a_program_of_the_repositorys_own_settings_waits_for_a_yes() {
        let (dir, repo) = repo();
        let marker = dir.join("ran");
        // Those that a tool sets up in many repositories are known.
        for (key, value) in [
            ("filter.lfs.process", "git-lfs filter-process"),
            ("credential.helper", "store"),
            ("alias.x", "!x"),
        ] {
            ok(&repo, &["config", key, value]).unwrap();
        }
        ok(&repo, &["status"]).unwrap();
        filter(&repo, &marker);
        std::fs::write(repo.join("a.txt"), "x").unwrap();
        for args in [
            &["status"][..],
            &["diff"],
            &["rev-parse", "HEAD"],
            &["add", "-A"],
        ] {
            let e = ok(&repo, args).unwrap_err().to_string();
            assert!(e.contains("(filter.x.clean)"), "{e}");
        }
        assert!(commit(&repo, "x", None).is_err() && !marker.exists());
        assert!(is_repo_root(&repo) && is_repo(&repo));

        let now = || {
            git_trust::named(&repo, &git_trust::settings(&repo).unwrap())
                .unwrap()
                .id
        };
        let id = now();
        git_trust::allow(&id);
        ok(&repo, &["add", "-A"]).unwrap();
        assert!(marker.exists());
        // The yes was to these settings.
        ok(&repo, &["config", "core.sshCommand", "other"]).unwrap();
        assert!(now() != id && ok(&repo, &["status"]).is_err());
        ok(&repo, &["config", "--unset", "core.sshCommand"]).unwrap();
        ok(&repo, &["status"]).unwrap();
        git_trust::forget(&[id]);
        assert!(ok(&repo, &["status"]).is_err());
    }

    #[test]
    fn a_look_leaves_the_repositories_inside_alone() {
        let (dir, repo) = repo();
        let (sub, marker) = (repo.join("a/sub"), dir.join("ran"));
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "one").unwrap();
        let me = [
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ];
        let rules = "[submodule \"s\"]\n\tpath = a/sub\n\turl = x\n\tignore = none\n";
        std::fs::write(repo.join(".gitmodules"), rules).unwrap();
        for at in [&sub, &repo] {
            ok(at, &["init", "-q"]).unwrap();
            ok(at, &["add", "."]).unwrap();
            ok(at, &[&me[..], &["commit", "-qm", "x"]].concat()).unwrap();
        }
        filter(&sub, &marker);
        std::fs::write(sub.join("a.txt"), "two").unwrap();
        ok(&repo, &["status"]).unwrap();
        ok(&repo, &["diff", "HEAD"]).unwrap();
        assert!(!marker.exists());
        // These would look into it.
        std::fs::write(repo.join("b.txt"), "x").unwrap();
        let part = bunshn_protocol::CommitFile {
            path: "b.txt".into(),
            hunks: None,
        };
        ok(&repo, &["remote", "add", "origin", "../none"]).unwrap();
        for (what, done) in [
            ("commit", commit(&repo, "x", None).map(drop)),
            ("part", crate::review::commit_hunks(&repo, "x", &[part])),
            ("stash", crate::stash::changed(&repo).map(drop)),
            ("push", push(&repo).map(drop)),
        ] {
            let e = done.expect_err(what).to_string();
            assert!(e.contains("(filter.x.clean)"), "{what}: {e}");
        }
        assert!(!marker.exists());
        // Also one further down.
        ok(&sub, &["config", "--unset", "filter.x.clean"]).unwrap();
        let (inner, marker) = (sub.join("in"), dir.join("ran too"));
        std::fs::create_dir(&inner).unwrap();
        ok(&inner, &["init", "-q"]).unwrap();
        ok(
            &inner,
            &[&me[..], &["commit", "-qm", "x", "--allow-empty"]].concat(),
        )
        .unwrap();
        ok(&sub, &["add", "in"]).unwrap();
        git_trust::check_inside(&repo).unwrap();
        filter(&inner, &marker);
        assert!(git_trust::check_inside(&repo).is_err());
    }

    /// Only the command itself is one that looks.
    #[test]
    fn a_branch_may_be_called_diff() {
        let (_dir, repo) = repo();
        ok(&repo, &["branch", "diff"]).unwrap();
        ok(&repo, &["-c", "color.ui=never", "checkout", "-q", "diff"]).unwrap();
        assert_eq!(current_branch(&repo).as_deref(), Some("diff"));
        ok(&repo, &["-c", "color.ui=never", "diff"]).unwrap();
    }

    #[test]
    fn a_file_in_place_of_a_folder_spares_what_is_ignored_in_it() {
        let (_dir, repo) = repo();
        let refused = || {
            let new = std::collections::BTreeSet::from(["d".to_owned()]);
            crate::branches::refuse_ignored_of(&repo, &new)
        };
        std::fs::create_dir_all(repo.join("d/e")).unwrap();
        std::fs::write(repo.join("d/e/keys.txt"), "mine").unwrap();
        refused().unwrap();
        std::fs::create_dir_all(repo.join(".git/info")).unwrap();
        std::fs::write(repo.join(".git/info/exclude"), "keys.txt\n").unwrap();
        let e = refused().unwrap_err().to_string();
        assert!(e.starts_with("d/e/keys.txt"), "{e}");
    }

    #[test]
    fn a_submodule_runs_no_hook_of_its_own() {
        let (dir, repo) = repo();
        let (other, marker) = (dir.join("other"), dir.join("ran"));
        ok(&repo, &["clone", "-q", ".", "../other"]).unwrap();
        let me = [
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
        ];
        let commit = |at: &Path, text: &str| {
            std::fs::write(at.join("a.txt"), text).unwrap();
            ok(at, &["add", "."]).unwrap();
            ok(at, &[&me[..], &["commit", "-qm", text]].concat()).unwrap();
        };
        commit(&other, "one");
        let add = [
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            "../other",
            "sub",
        ];
        let url = crate::files::slashed(&other.to_string_lossy());
        ok(&repo, &add.map(|a| if a == "../other" { &*url } else { a })).unwrap();
        commit(&repo, "one");
        commit(&repo.join("sub"), "two");
        commit(&repo, "two");
        let run = format!(
            "echo ran > '{}'",
            crate::files::slashed(&marker.to_string_lossy())
        );
        for (key, value) in [
            ("hook.h.command", &*run),
            ("hook.h.event", "reference-transaction"),
        ] {
            ok(&repo.join("sub"), &["config", key, value]).unwrap();
        }
        ok(&repo, &["config", "submodule.recurse", "true"]).unwrap();
        ok(&repo, &["reset", "-q", "--hard", "HEAD~1"]).unwrap();
        assert!(!marker.exists());
        // It does run where nothing stops it.
        let open = command(&repo, &["reset", "-q", "--hard", "ORIG_HEAD"]);
        assert!(run_with(open, None, LOCAL).unwrap().ok && marker.exists());
    }

    /// Such a name cannot be turned off, so nothing runs.
    #[test]
    fn a_hook_name_that_is_not_utf8_is_refused() {
        let (_dir, repo) = repo();
        let config = repo.join(".git/config");
        let mut text = std::fs::read(&config).unwrap();
        text.extend_from_slice(b"[hook \"a\xffb\"]\n\tevent = post-merge\n");
        std::fs::write(&config, text).unwrap();
        assert!(Quiet::of(&repo).is_err());
        // Where the repository is, git says without a look at the settings.
        assert!(is_repo(&repo) && ok(&repo, &["rev-parse", "HEAD"]).is_err());
        // Another one does no harm.
        let text = String::from_utf8_lossy(&std::fs::read(&config).unwrap()).into_owned();
        let mut text = text.as_bytes()[..text.find("[hook").unwrap()].to_vec();
        text.extend_from_slice(b"[branch \"a\xffb\"]\n\tremote = origin\n");
        std::fs::write(&config, text).unwrap();
        Quiet::of(&repo).unwrap();
    }

    /// The question where the repository is goes to no other computer either.
    #[cfg(windows)]
    #[test]
    fn a_repository_on_another_computer_is_not_asked_where_it_is() {
        let dir = crate::temp::temp_dir("git");
        std::fs::write(dir.join(".git"), "gitdir: //bunshn.invalid/x/.git\n").unwrap();
        for args in [&["rev-parse", "--show-toplevel"][..], &["status"]] {
            let e = run_git(&dir, args, LOCAL).map(drop).unwrap_err();
            assert!(e.to_string().contains("git does not run here"), "{e}");
        }
    }

    /// An agent can change the settings between any two commands, also in a file they include.
    #[test]
    fn settings_changed_between_two_commands_hold_for_the_second() {
        let (dir, repo) = repo();
        let (hooked, filtered) = (dir.join("hooked"), dir.join("filtered"));
        ok(&repo, &["config", "include.path", "more"]).unwrap();
        let update = ["update-ref", "refs/bunshn/test", "HEAD"];
        ok(&repo, &update).unwrap();
        assert_eq!(status(&repo, false).unwrap().remote_url, None);

        let hook = format!(
            "[hook \"n\"]\n\tevent = reference-transaction\n\tcommand = echo ran > '{}'\n\
             [remote \"origin\"]\n\turl = https://example.com/o/r\n",
            crate::files::slashed(&hooked.to_string_lossy())
        );
        std::fs::write(repo.join(".git/more"), hook).unwrap();
        let url = status(&repo, false).unwrap().remote_url;
        assert_eq!(url.as_deref(), Some("https://example.com/o/r"));
        ok(&repo, &["update-ref", "-d", "refs/bunshn/test"]).unwrap();
        assert!(!hooked.exists());
        // It does run when nothing turns it off: otherwise this proves nothing.
        assert!(run_hooked(&repo, &update, LOCAL).unwrap().ok);
        if std::fs::remove_file(&hooked).is_err() {
            eprintln!("skipped: git before 2.54 has no named hooks");
        }

        filter(&repo, &filtered);
        std::fs::write(repo.join("a.txt"), "x").unwrap();
        assert!(is_repo_root(&repo) && !git_path_exists(&repo, "MERGE_HEAD").unwrap());
        assert!(common_dir(&repo).is_some());
        for refused in [
            status(&repo, false).map(drop),
            ok(&repo, &["add", "-A"]).map(drop),
            ok(&repo, &["rev-parse", "--show-toplevel", "HEAD"]).map(drop),
        ] {
            let e = refused.unwrap_err().to_string();
            assert!(e.contains("(filter.x.clean)"), "{e}");
        }
        assert!(!hooked.exists() && !filtered.exists());
    }

    /// Git that is killed leaves its lock on the index, which then stops the user's own commands.
    #[test]
    fn a_merge_that_takes_too_long_names_the_lock_it_left() {
        let (_dir, repo) = repo();
        let run = |args: &[&str]| ok(&repo, args).unwrap();
        run(&["config", "user.name", "T"]);
        run(&["config", "user.email", "t@example.com"]);
        run(&["config", "commit.gpgsign", "false"]);
        run(&["config", "filter.slow.clean", "cat"]);
        run(&["config", "filter.slow.smudge", "sleep 5; cat"]);
        say_yes(&repo);
        let main = current_branch(&repo).unwrap();
        run(&["checkout", "-qb", "child"]);
        std::fs::write(repo.join(".gitattributes"), "*.slow filter=slow\n").unwrap();
        std::fs::write(repo.join("a.slow"), "a\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-qm", "slow"]);
        run(&["checkout", "-q", &main]);
        let err = merge_within(&repo, "child", Duration::from_secs(2)).unwrap_err();
        assert!(err.to_string().contains("index.lock"), "{err:#}");
    }

    /// A folder and a branch no thread knows of would stay for good. A checkout that is cut off
    /// leaves the worktree locked.
    #[test]
    fn a_failed_worktree_leaves_nothing_behind() {
        let (dir, repo) = repo();
        let root = dir.join("trees");
        let run = |args: &[&str]| ok(&repo, args).unwrap();
        run(&["config", "filter.slow.smudge", "sleep 5; cat"]);
        say_yes(&repo);
        std::fs::write(repo.join(".gitattributes"), ".gitignore filter=slow\n").unwrap();
        run(&["add", ".gitattributes"]);
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "slow"];
        run(&[&me[..], &commit].concat());
        let add = || add_worktree(&repo, &root, "bunshn/", "Fix it", None);
        let cut = add_within(
            &repo,
            &root,
            "bunshn/",
            "Fix it",
            None,
            Duration::from_secs(2),
        );
        assert!(cut.is_err());
        assert_eq!(std::fs::read_dir(&root).unwrap().count(), 0);
        assert_eq!(ok(&repo, &["branch", "--list", "bunshn/*"]).unwrap(), "");
        run(&["config", "--unset", "filter.slow.smudge"]);
        assert_eq!(add().unwrap().1, "bunshn/fix-it");
        // The next thread of that title has one of its own.
        assert_eq!(add().unwrap().1, "bunshn/fix-it-2");
    }

    /// Somebody made a branch of that name a moment before: the clean-up must not take it.
    #[test]
    fn a_failed_worktree_leaves_the_branch_of_somebody_else() {
        let (dir, repo) = repo();
        let base = ok(&repo, &["rev-parse", "HEAD"]).unwrap();
        ok(&repo, &["switch", "-q", "-c", "theirs"]).unwrap();
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = [
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
        ];
        ok(&repo, &[&me[..], &commit, &["-m", "work"]].concat()).unwrap();
        ok(&repo, &["switch", "-q", "-"]).unwrap();
        let tree = dir.join("tree");
        assert!(add_at(&repo, &tree, "theirs", base.trim(), WORKTREE_ADD).is_err());
        assert!(has_branch(&repo, "theirs") && !tree.exists());
    }

    /// Its own commits have nothing to do with the branch it starts from.
    #[test]
    fn a_new_worktree_follows_no_remote_branch() {
        let (dir, repo) = repo();
        let me = repo.to_string_lossy();
        ok(&repo, &["remote", "add", "origin", &me]).unwrap();
        ok(&repo, &["fetch", "-q", "origin"]).unwrap();
        let refs = ok(
            &repo,
            &["for-each-ref", "--format=%(refname:short)", "refs/remotes"],
        );
        let refs = refs.unwrap();
        let base = refs
            .lines()
            .find(|r| r.contains('/') && !r.ends_with("HEAD"))
            .unwrap();
        let root = dir.join("trees");
        let (tree, _) = add_worktree(&repo, &root, "bunshn/", "x", Some(base)).unwrap();
        assert!(ok(&tree, &["rev-parse", "@{upstream}"]).is_err());
    }

    /// A folder that git no longer calls a worktree, as a removal stopped half way, can have been
    /// worked in since.
    #[test]
    fn what_is_left_of_a_worktree_is_looked_at_before_it_goes() {
        let (dir, repo) = repo();
        std::fs::write(repo.join("a.txt"), "a\n").unwrap();
        std::fs::write(repo.join("b.txt"), "b\n").unwrap();
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        ok(&repo, &["add", "."]).unwrap();
        let me = ["-c", "user.name=T", "-c", "user.email=t@example.com"];
        let commit = ["-c", "commit.gpgsign=false", "commit", "-qm", "files"];
        ok(&repo, &[&me[..], &commit].concat()).unwrap();
        let tree = dir.join("tree");
        let half_gone = || {
            let add = ["worktree", "add", "-q", "-B", "b", &tree.to_string_lossy()];
            ok(&repo, &add).unwrap();
            std::fs::remove_file(tree.join(".git")).unwrap();
            std::fs::remove_file(tree.join("b.txt")).unwrap();
            std::fs::remove_file(tree.join(".gitignore")).unwrap();
            ok(&repo, &["worktree", "prune"]).unwrap();
            std::fs::write(tree.join("x.log"), "ignored").unwrap();
        };
        for (name, text) in [("a.txt", "work\n"), ("new.txt", "new\n")] {
            half_gone();
            std::fs::write(tree.join(name), text).unwrap();
            let e = remove_worktree(&repo, &tree, "b", false, false).unwrap_err();
            assert!(e.to_string().contains("stays"), "{e}");
            assert_eq!(std::fs::read_to_string(tree.join(name)).unwrap(), text);
            std::fs::remove_dir_all(&tree).unwrap();
        }
        half_gone();
        remove_worktree(&repo, &tree, "b", false, false).unwrap();
        assert!(!tree.exists());
    }

    /// Settings as `git`, `git lfs`, `gh`, editors and git gui write them.
    #[test]
    fn ordinary_setups_are_not_asked_about() {
        let (dir, repo) = repo();
        let written = [
            // Clone, partial and sparse clone, submodules, worktrees.
            ("core.autocrlf", "true"),
            ("core.ignorecase", "true"),
            ("core.symlinks", "false"),
            ("core.protectNTFS", "false"),
            ("remote.origin.url", "https://example.com/a.git"),
            ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
            ("remote.origin.promisor", "true"),
            ("remote.origin.partialclonefilter", "blob:none"),
            ("remote.upstream.url", "git@example.com:b.git"),
            ("remote.pushDefault", "origin"),
            ("branch.main.remote", "origin"),
            ("branch.main.merge", "refs/heads/main"),
            ("branch.main.rebase", "true"),
            ("extensions.worktreeConfig", "true"),
            ("core.sparseCheckout", "true"),
            ("core.sparseCheckoutCone", "true"),
            ("index.sparse", "true"),
            ("submodule.lib.url", "https://example.com/lib.git"),
            ("submodule.lib.active", "true"),
            ("submodule.lib.update", "rebase"),
            ("core.worktree", ".."),
            // LFS.
            ("filter.lfs.clean", "git-lfs clean -- %f"),
            ("filter.lfs.smudge", "git-lfs smudge -- %f"),
            ("filter.lfs.process", "git-lfs filter-process"),
            ("filter.lfs.required", "true"),
            ("lfs.repositoryformatversion", "0"),
            (
                "lfs.https://example.com/a.git/info/lfs.locksverify",
                "false",
            ),
            ("lfs.https://example.com/a.git/info/lfs.access", "basic"),
            // Hooks in a folder, signing.
            ("core.hooksPath", ".husky/_"),
            ("commit.gpgSign", "true"),
            ("tag.gpgSign", "true"),
            ("gpg.format", "ssh"),
            ("gpg.ssh.allowedSignersFile", "signers"),
            ("user.signingKey", "~/.ssh/id.pub"),
            // gh, editors, git gui, maintenance.
            ("remote.origin.gh-resolved", "base"),
            ("branch.main.gh-merge-base", "main"),
            ("branch.main.vscode-merge-base", "origin/main"),
            ("branch.main.github-pr-owner-number", "a#b#1"),
            ("gui.wmstate", "normal"),
            ("gui.geometry", "887x427+78+78 189 193"),
            ("difftool.sourcetree.cmd", "tool \"$LOCAL\""),
            ("maintenance.auto", "false"),
            ("maintenance.strategy", "incremental"),
            ("gc.auto", "0"),
            ("credential.https://dev.azure.com.useHttpPath", "true"),
            ("gitflow.branch.master", "main"),
            ("core.fsmonitor", "true"),
            ("core.untrackedCache", "true"),
            ("feature.manyFiles", "true"),
            ("http.sslBackend", "schannel"),
            ("http.sslVerify", "True"),
            ("http.postBuffer", "524288000"),
            (
                "http.https://github.com/.extraheader",
                "AUTHORIZATION: basic x",
            ),
            ("oh-my-zsh.hide-dirty", "1"),
            ("bash.showDirtyState", "false"),
            ("github.user", "a"),
            ("lfs.setlockablereadonly", "false"),
            ("gc.bigPackThreshold", "1g"),
        ];
        for (key, value) in written {
            ok(&repo, &["config", key, value]).unwrap_or_else(|e| panic!("{key}: {e}"));
        }
        let settings = git_trust::settings(&repo).unwrap();
        let asked = git_trust::named(&repo, &settings).map(|n| n.lines);
        assert_eq!(asked, None, "in {}", dir.display());
    }

    #[test]
    fn a_setting_that_is_not_known_is_asked_about() {
        let (_dir, repo) = repo();
        for key in [
            "core.somethingnew",
            "newsection.command",
            "lfs.customtransfer.x.path",
            "tar.x.command",
            "diff.x.command",
            "branch.main.newkey",
            "core.unsetenvvars",
            "http.proxy",
            "http.cookieFile",
            "http.sslVerify",
            "http.https://example.com.proxy",
            "remote.origin.proxy",
            "core.fsmonitor",
        ] {
            ok(&repo, &["config", key, "program"]).unwrap();
            let e = ok(&repo, &["status"]).unwrap_err().to_string();
            // Git says the section and the name in small letters.
            let said = e.to_lowercase();
            assert!(
                said.contains(&format!("({})", key.to_lowercase())),
                "{key}: {e}"
            );
            ok(&repo, &["config", "--unset", key]).unwrap();
        }
        for (key, value) in [
            ("http.sslVerify", ""),
            ("http.schannelCheckRevoke", ""),
            ("core.sshCommand", " "),
            ("remote.origin.uploadpack", ""),
            ("diff.x.textconv", " "),
            ("filter.x.clean", " "),
        ] {
            ok(&repo, &["config", key, value]).unwrap();
            assert!(ok(&repo, &["status"]).is_err(), "{key}");
            ok(&repo, &["config", "--unset", key]).unwrap();
        }
        ok(&repo, &["config", "filter.x.clean", ""]).unwrap();
        ok(&repo, &["status"]).unwrap();
    }

    #[test]
    fn git_config_does_not_read_a_file_the_environment_names() {
        let cmd = command(Path::new("."), &["config", "--list"]);
        let mut envs = cmd.get_envs();
        assert!(envs.any(|(name, value)| name == "GIT_CONFIG" && value.is_none()));
    }

    #[test]
    fn a_look_at_what_is_left_runs_no_hook_of_those_settings() {
        let (dir, repo) = repo();
        let project = dir.join("project");
        let add = ["worktree", "add", "-q", "-b", "p"];
        ok(&repo, &[&add[..], &[&project.to_string_lossy()]].concat()).unwrap();
        ok(&repo, &["config", "extensions.worktreeConfig", "true"]).unwrap();
        let marker = dir.join("ran");
        let to = marker.to_string_lossy().replace('\\', "/");
        let command = format!("echo ran > '{to}'");
        for (key, value) in [
            ("hook.x.command", command.as_str()),
            ("hook.x.event", "post-index-change"),
        ] {
            ok(&repo, &["config", "--worktree", key, value]).unwrap();
        }
        let left = dir.join("left");
        std::fs::create_dir(&left).unwrap();
        let _ = std::fs::remove_file(&marker);
        holds_only(&project, &left, "HEAD").unwrap();
        assert!(!marker.exists());
    }

    /// Also after a yes to it: what turns hooks off must reach git's own child processes.
    #[test]
    fn a_setting_cannot_drop_what_turns_hooks_off() {
        let (dir, repo) = repo();
        let marker = dir.join("ran");
        let to = marker.to_string_lossy().replace('\\', "/");
        let hook = repo.join(".git/hooks/reference-transaction");
        std::fs::write(&hook, format!("#!/bin/sh\necho ran > '{to}'\n")).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
        let drop = "GIT_CONFIG_PARAMETERS,GIT_CONFIG_COUNT";
        ok(&repo, &["config", "core.unsetenvvars", drop]).unwrap();
        say_yes(&repo);
        // A branch made by a child process of git's, which has only what was passed on.
        let tree = dir.join("tree");
        let add = ["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()];
        ok(&repo, &add).unwrap();
        assert!(!marker.exists());
    }

    /// The settings of one worktree are not listed from the project folder.
    #[test]
    fn a_worktree_is_checked_before_it_is_removed() {
        let (dir, repo) = repo();
        let tree = dir.join("tree");
        let add = ["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()];
        ok(&repo, &add).unwrap();
        ok(&repo, &["config", "extensions.worktreeConfig", "true"]).unwrap();
        let marker = dir.join("ran");
        let to = marker.to_string_lossy().replace('\\', "/");
        std::fs::write(tree.join(".gitattributes"), "* filter=x\n").unwrap();
        let clean = format!("echo ran > '{to}'; cat");
        ok(&tree, &["config", "--worktree", "filter.x.clean", &clean]).unwrap();
        std::fs::write(tree.join(".gitignore"), "*.tmp\n").unwrap();
        let e = remove_worktree(&repo, &tree, "b", false, false).unwrap_err();
        assert!(e.to_string().contains("(filter.x.clean)"), "{e}");
        assert!(!marker.exists() && tree.join(".git").exists());
    }

    /// A project that is a worktree itself: what is left of another one is looked at with the
    /// settings of the main one.
    #[test]
    fn what_is_left_is_looked_at_under_the_settings_that_hold_there() {
        let (dir, repo) = repo();
        let project = dir.join("project");
        let add = ["worktree", "add", "-q", "-b", "p"];
        ok(&repo, &[&add[..], &[&project.to_string_lossy()]].concat()).unwrap();
        ok(&repo, &["config", "extensions.worktreeConfig", "true"]).unwrap();
        let marker = dir.join("ran");
        let to = marker.to_string_lossy().replace('\\', "/");
        let clean = format!("echo ran > '{to}'; cat");
        ok(&repo, &["config", "--worktree", "filter.x.clean", &clean]).unwrap();
        let left = dir.join("left");
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join(".gitattributes"), "* filter=x\n").unwrap();
        std::fs::write(left.join(".gitignore"), "changed\n").unwrap();
        Quiet::of(&project).unwrap();
        let e = holds_only(&project, &left, "HEAD").unwrap_err();
        assert!(e.to_string().contains("(filter.x.clean)"), "{e}");
        assert!(!marker.exists());
    }

    /// Git takes the worktree off its list, then stops at the open file. A later attempt has to
    /// finish the job, also without `force`.
    #[cfg(windows)]
    #[test]
    fn a_worktree_with_an_open_file_is_removed_once_it_closes() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let (dir, repo) = repo();
        let tree = dir.join("tree");
        let add = ["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()];
        ok(&repo, &add).unwrap();
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).share_mode(0);
        let held = open.open(tree.join("run.log")).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(1000));
                drop(held);
            });
            let kept = remove_worktree(&repo, &tree, "b", true, false).unwrap();
            assert_eq!(kept, None);
        });
        assert!(!tree.exists());
    }

    /// Longer than git and a few quick retries take: a process that is slow to exit.
    #[cfg(windows)]
    #[test]
    fn a_worktree_held_for_long_is_removed_once_it_is_let_go() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let (dir, repo) = repo();
        let tree = dir.join("tree");
        let add = ["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()];
        ok(&repo, &add).unwrap();
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).share_mode(0);
        let held = open.open(tree.join("run.log")).unwrap();
        std::thread::scope(|s| {
            s.spawn(|| {
                std::thread::sleep(Duration::from_millis(5000));
                drop(held);
            });
            let kept = remove_worktree(&repo, &tree, "b", true, true).unwrap();
            assert_eq!(kept, None);
        });
        assert!(!tree.exists());
    }

    /// Git's list no longer has it, the error names the folder, and a later call finishes.
    #[cfg(windows)]
    #[test]
    fn a_worktree_that_stays_held_is_reported_and_can_be_removed_later() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let (dir, repo) = repo();
        let tree = dir.join("tree");
        let add = ["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()];
        ok(&repo, &add).unwrap();
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).share_mode(0);
        let held = open.open(tree.join("run.log")).unwrap();
        let brief = Duration::from_millis(500);
        let e = remove_worktree_within(brief, &repo, &tree, "b", true, true).unwrap_err();
        let e = e.to_string();
        assert!(e.contains(&*tree.to_string_lossy()), "{e}");
        assert!(e.contains("a program still uses it"), "{e}");
        let listed = ok(&repo, &["worktree", "list", "--porcelain"]).unwrap();
        assert_eq!(listed.matches("worktree ").count(), 1, "{listed}");
        assert!(has_branch(&repo, "b"));
        drop(held);
        remove_worktree(&repo, &tree, "b", true, true).unwrap();
        assert!(!tree.exists() && !has_branch(&repo, "b"));
    }

    /// Git can use up the limit on the files of a large worktree before it stops at the folder:
    /// it still has to be asked again.
    #[cfg(windows)]
    #[test]
    fn a_first_attempt_that_uses_up_the_limit_is_followed_by_another() {
        use std::os::windows::fs::OpenOptionsExt as _;
        let (dir, repo) = repo();
        let tree = dir.join("tree");
        let add = ["worktree", "add", "-q", "-b", "b", &tree.to_string_lossy()];
        ok(&repo, &add).unwrap();
        let mut open = std::fs::OpenOptions::new();
        open.write(true).create(true).share_mode(0);
        let _held = open.open(tree.join("run.log")).unwrap();
        let none = Duration::ZERO;
        let e = remove_worktree_within(none, &repo, &tree, "b", true, true).unwrap_err();
        assert!(e.to_string().contains("a program still uses it"), "{e}");
    }

    #[test]
    fn slugs_and_urls() {
        assert_eq!(slugify("Fix the Login bug!"), "fix-the-login-bug");
        assert_eq!(slugify("  ../.. "), "thread");
        assert_eq!(slugify(&"a".repeat(80)).len(), 40);
        assert_eq!(
            sanitize_url("https://user:tok@github.com/o/r.git"),
            "https://github.com/o/r.git"
        );
        assert_eq!(
            sanitize_url("git@github.com:o/r.git"),
            "git@github.com:o/r.git"
        );
    }

    #[test]
    fn builds_compare_url_and_api_request() {
        let repo = GithubRepo {
            owner: "acme".into(),
            repo: "widgets".into(),
        };
        assert_eq!(
            compare_url(
                &repo,
                "main",
                "bunshn/fix-it",
                "Fix it & more",
                "Body\nline"
            ),
            "https://github.com/acme/widgets/compare/main...bunshn/fix-it?expand=1&title=Fix%20it%20%26%20more&body=Body%0Aline"
        );
        let req = github_pr_request(
            "https://api.github.com/",
            &repo,
            "T",
            "B \"q\"",
            "bunshn/fix-it",
            "main",
            true,
        );
        assert_eq!(req.url, "https://api.github.com/repos/acme/widgets/pulls");
        assert_eq!(
            req.body,
            serde_json::json!({
                "title": "T", "body": "B \"q\"", "head": "bunshn/fix-it", "base": "main", "draft": true
            })
        );
        let cfg = curl_config(&req, "tok123");
        assert!(cfg.contains("url = \"https://api.github.com/repos/acme/widgets/pulls\""));
        assert!(cfg.contains("header = \"Authorization: Bearer tok123\""));
        assert!(cfg.contains("data = \"{\\\""), "{cfg}");
        assert!(cfg.contains("\\\"base\\\":\\\"main\\\""), "{cfg}");
        assert!(cfg.contains("write-out = \"\\n%{http_code}\""));
    }

    #[test]
    fn interprets_api_responses() {
        assert_eq!(
            parse_api_response(
                "{\"html_url\":\"https://github.com/a/b/pull/7\",\"number\":7}\n201"
            ),
            ApiOutcome::Created {
                url: "https://github.com/a/b/pull/7".into(),
                number: Some(7)
            }
        );
        assert_eq!(
            parse_api_response("{\"message\":\"Bad credentials\"}\n401"),
            ApiOutcome::Unauthorized
        );
        let ApiOutcome::Failed(m) = parse_api_response(
            "{\"message\":\"Validation Failed\",\"errors\":[{\"message\":\"A pull request already exists\"}]}\n422",
        ) else {
            panic!()
        };
        assert!(m.contains("422") && m.contains("already exists"), "{m}");
    }

    #[test]
    fn reads_pr_states() {
        let st = |j: &str| parse_pr_state(&serde_json::from_str(j).unwrap());
        assert_eq!(
            st(r#"{"state":"OPEN","mergedAt":null}"#),
            Some(PrState::Open)
        );
        assert_eq!(
            st(r#"{"state":"MERGED","mergedAt":"2026-01-01T00:00:00Z"}"#),
            Some(PrState::Merged)
        );
        assert_eq!(
            st(r#"{"state":"CLOSED","mergedAt":null}"#),
            Some(PrState::Closed)
        );
        assert_eq!(
            st(r#"{"state":"closed","merged_at":"2026-01-01T00:00:00Z"}"#),
            Some(PrState::Merged)
        );
        assert_eq!(
            st(r#"{"state":"closed","merged_at":null}"#),
            Some(PrState::Closed)
        );
        assert_eq!(st(r#"{"message":"Not Found"}"#), None);
        let get = PrRequest {
            url: "u".into(),
            body: serde_json::Value::Null,
        };
        let cfg = curl_config(&get, "t");
        assert!(!cfg.contains("POST") && !cfg.contains("data ="), "{cfg}");
    }
}
