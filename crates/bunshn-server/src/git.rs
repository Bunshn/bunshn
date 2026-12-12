//! Git for a thread's own checkout (the user's repository), as opposed to the shadow repository
//! in `checkpoint.rs`. Every call is a short-lived `git` child with a timeout, no terminal
//! prompts and no optional index writes, so it can neither hang nor disturb the user's repo.

use std::{
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use anyhow::{Result, anyhow, bail};
use bunshn_protocol::{DirtyFile, DirtyStatus, GitStatus, PrState};

use crate::checkpoint::{Output, run_with};

const LOCAL: Duration = Duration::from_secs(60);
const NETWORK: Duration = Duration::from_secs(120);
const WORKTREE_ADD: Duration = Duration::from_secs(300);
const MAX_DIRTY: usize = 5000;

fn command(cwd: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new("git");
    cmd.args([
        "-c",
        "core.quotepath=false",
        "-c",
        "core.longpaths=true",
        "-c",
        "core.fsmonitor=false",
    ])
    .args(args)
    .current_dir(cwd)
    // Fail instead of asking: no terminal prompt, no credential-manager UI, no index refresh.
    .env("GIT_TERMINAL_PROMPT", "0")
    .env("GCM_INTERACTIVE", "never")
    .env("GIT_OPTIONAL_LOCKS", "0")
    // Paths are file names, not globs: `[id].tsx` must not also match `i.tsx`.
    .env("GIT_LITERAL_PATHSPECS", "1");
    cmd
}

pub fn run_git(cwd: &Path, args: &[&str], timeout: Duration) -> Result<Output> {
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
    let out = run_git(
        cwd,
        &[
            "status",
            "--porcelain=v2",
            "-b",
            "-z",
            "--untracked-files=all",
        ],
        LOCAL,
    )?;
    if !out.ok {
        bail!("git status: {}", out.stderr.trim());
    }
    let mut st = parse_status(&out.stdout);
    st.is_worktree = is_worktree;
    st.remote_url = remote_url(cwd).map(|u| sanitize_url(&u));
    st.default_branch = default_branch(cwd);
    Ok(st)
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

fn default_branch(cwd: &Path) -> Option<String> {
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

/// Create `<root>/<thread slug>` as a worktree of `project` on a new branch `bunshn/<slug>` from
/// `base` (default HEAD). The slug is made unique among existing directories and branches.
/// Returns (path, branch).
pub fn add_worktree(
    project: &Path,
    root: &Path,
    title: &str,
    base: Option<&str>,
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
    let mut n = 1;
    let (path, branch) = loop {
        let name = if n == 1 {
            slug.clone()
        } else {
            format!("{slug}-{n}")
        };
        let branch = format!("bunshn/{name}");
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
        if !taken && !path.exists() {
            break (path, branch);
        }
        n += 1;
    };
    std::fs::create_dir_all(root)?;
    let out = run_git(
        project,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            &path.to_string_lossy(),
            base,
        ],
        WORKTREE_ADD,
    )?;
    if !out.ok {
        bail!("git worktree add: {}", out.stderr.trim());
    }
    Ok((path, branch))
}

/// Remove a worktree (retrying briefly: on Windows an agent that was just stopped may still hold
/// the directory), then optionally delete its branch. A branch with unmerged work is only
/// deleted when `force`.
pub fn remove_worktree(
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
    let mut last = String::new();
    let mut removed = false;
    for attempt in 0..10 {
        let out = run_git(project, &args, LOCAL)?;
        if out.ok {
            removed = true;
            break;
        }
        last = out.stderr.trim().to_owned();
        // On Windows an earlier attempt can delete the worktree's `.git` file and then stop at a
        // file still held open, leaving a folder git no longer calls a worktree: delete it here.
        if force && last.contains("is not a working tree") {
            let _ = std::fs::remove_dir_all(worktree);
        }
        // Already gone (e.g. deleted by hand): just forget it.
        if !worktree.exists() {
            let _ = run_git(project, &["worktree", "prune"], LOCAL);
            removed = true;
            break;
        }
        if attempt < 9 {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
    if !removed {
        bail!("git worktree remove: {last}");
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

/// Commit in `cwd` with the user's own identity. `paths: None` stages everything first.
pub fn commit(cwd: &Path, message: &str, paths: Option<&[String]>) -> Result<String> {
    if message.trim().is_empty() {
        bail!("commit message is empty");
    }
    match paths {
        None => {
            ok(cwd, &["add", "-A"])?;
        }
        Some([]) => bail!("no paths to commit"),
        Some(paths) => {
            let mut args = vec!["add", "-A", "--"];
            args.extend(paths.iter().map(String::as_str));
            ok(cwd, &args)?;
        }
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
    let args: Vec<&str> = if has_upstream {
        vec!["push"]
    } else {
        vec!["push", "-u", remote, &branch]
    };
    let out = run_git(cwd, &args, NETWORK).map_err(|e| anyhow!("git push: {e:#}"))?;
    if !out.ok {
        bail!("git push: {}", out.stderr.trim());
    }
    Ok(())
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

/// `owner/repo` of a github.com remote in https, ssh or scp form.
pub fn parse_github_remote(url: &str) -> Option<GithubRepo> {
    let url = url.trim();
    let path = if let Some(rest) = url.strip_prefix("git@github.com:") {
        rest
    } else {
        let (_, rest) = url.split_once("://")?;
        let rest = rest.rsplit_once('@').map_or(rest, |(_, r)| r);
        let (host, path) = rest.split_once('/')?;
        let host = host.split(':').next().unwrap_or(host);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repo) = path.split_once('/')?;
    if owner.is_empty() || repo.is_empty() || repo.contains('/') {
        return None;
    }
    Some(GithubRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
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
/// logged, never stored.
pub fn github_token(cwd: &Path) -> Option<String> {
    let out = run_with(
        command(cwd, &["credential", "fill"]),
        Some(b"protocol=https\nhost=github.com\n\n"),
        Duration::from_secs(15),
    )
    .ok()?;
    if !out.ok {
        return None;
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .find_map(|l| l.strip_prefix("password="))
        .map(str::to_owned)
        .filter(|t| !t.is_empty())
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
    let mut cmd = Command::new("curl");
    cmd.args(["-K", "-"]).current_dir(cwd);
    run_with(
        cmd,
        Some(curl_config(req, token).as_bytes()),
        Duration::from_secs(45),
    )
    .ok()
    .filter(|out| out.ok)
    .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// A pull request's state from `gh pr view --json state,mergedAt` or the REST `pulls/<n>`
/// object (`state` open/closed plus `merged_at`).
pub fn parse_pr_state(json: &serde_json::Value) -> Option<PrState> {
    let merged = ["mergedAt", "merged_at"]
        .iter()
        .any(|k| json[*k].as_str().is_some_and(|s| !s.is_empty()));
    match json["state"].as_str()?.to_ascii_lowercase().as_str() {
        "merged" => Some(PrState::Merged),
        "closed" if merged => Some(PrState::Merged),
        "closed" => Some(PrState::Closed),
        "open" => Some(PrState::Open),
        _ => None,
    }
}

/// Pull request `number`'s state through `gh`; `None` if gh is missing or fails.
pub fn gh_pr_state(gh: &std::ffi::OsStr, cwd: &Path, number: u64) -> Option<PrState> {
    let mut cmd = Command::new(gh);
    cmd.args([
        "pr",
        "view",
        &number.to_string(),
        "--json",
        "state,mergedAt",
    ])
    .current_dir(cwd)
    .env("GH_PROMPT_DISABLED", "1")
    .env("GH_NO_UPDATE_NOTIFIER", "1")
    .env("NO_COLOR", "1")
    .env("GIT_TERMINAL_PROMPT", "0");
    let out = run_with(cmd, None, NETWORK).ok().filter(|o| o.ok)?;
    parse_pr_state(&serde_json::from_slice(&out.stdout).ok()?)
}

/// Pull request `number`'s state through the REST API; `None` on any failure.
pub fn api_pr_state(
    cwd: &Path,
    api_base: &str,
    repo: &GithubRepo,
    number: u64,
    token: &str,
) -> Option<PrState> {
    let req = PrRequest {
        url: format!(
            "{}/repos/{}/{}/pulls/{number}",
            api_base.trim_end_matches('/'),
            repo.owner,
            repo.repo
        ),
        body: serde_json::Value::Null,
    };
    let out = curl(cwd, &req, token)?;
    let (body, code) = out.trim_end().rsplit_once('\n')?;
    if code.trim() != "200" {
        return None;
    }
    parse_pr_state(&serde_json::from_str(body).ok()?)
}

/// Result of trying `gh pr create`.
#[derive(Debug, PartialEq, Eq)]
pub enum GhOutcome {
    NotAvailable,
    Created(String),
    /// A pull request for the branch already exists.
    Existing(String),
    Failed(String),
}

pub fn gh_create_pr(
    gh: &std::ffi::OsStr,
    cwd: &Path,
    title: &str,
    body: &str,
    base: &str,
    head: &str,
    draft: bool,
) -> GhOutcome {
    let mut cmd = Command::new(gh);
    cmd.args(["pr", "create", "--title", title, "--body-file", "-"])
        .args(["--base", base, "--head", head])
        .current_dir(cwd)
        .env("GH_PROMPT_DISABLED", "1")
        .env("GH_NO_UPDATE_NOTIFIER", "1")
        .env("NO_COLOR", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    if draft {
        cmd.arg("--draft");
    }
    let out = match run_with(cmd, Some(body.as_bytes()), NETWORK) {
        Ok(o) => o,
        Err(e) => {
            let missing = e
                .downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound);
            return if missing {
                GhOutcome::NotAvailable
            } else {
                GhOutcome::Failed(format!("{e:#}"))
            };
        }
    };
    let find_url = |s: &str| {
        s.split_whitespace()
            .find(|w| w.starts_with("https://") && w.contains("/pull/"))
            .map(str::to_owned)
    };
    if out.ok {
        return match find_url(&String::from_utf8_lossy(&out.stdout)) {
            Some(url) => GhOutcome::Created(url),
            None => GhOutcome::Failed("gh printed no pull request URL".to_owned()),
        };
    }
    let err = out.stderr.trim();
    if err.contains("already exists")
        && let Some(url) = find_url(err)
    {
        return GhOutcome::Existing(url);
    }
    GhOutcome::Failed(err.to_owned())
}

/// The pull request number at the end of `.../pull/<n>`.
pub fn pr_number(url: &str) -> Option<u64> {
    url.rsplit_once("/pull/")?
        .1
        .split(['/', '?', '#'])
        .next()?
        .parse()
        .ok()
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
        assert_eq!(pr_number("https://github.com/o/r/pull/42"), Some(42));
        assert_eq!(pr_number("https://github.com/o/r/compare/a...b"), None);
    }

    #[test]
    fn parses_github_remotes() {
        let want = Some(GithubRepo {
            owner: "acme".into(),
            repo: "widgets".into(),
        });
        for url in [
            "https://github.com/acme/widgets.git",
            "https://github.com/acme/widgets",
            "https://user@github.com/acme/widgets.git",
            "git@github.com:acme/widgets.git",
            "ssh://git@github.com/acme/widgets.git",
            "ssh://git@github.com:22/acme/widgets.git",
        ] {
            assert_eq!(parse_github_remote(url), want, "{url}");
        }
        for url in [
            "https://gitlab.com/acme/widgets.git",
            "C:/some/bare.git",
            "/srv/git/x.git",
            "https://github.com/acme",
        ] {
            assert_eq!(parse_github_remote(url), None, "{url}");
        }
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
