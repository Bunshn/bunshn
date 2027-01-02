//! Updates that make a branch's own commits again on top of what comes in, where the project is
//! set to that.
//!
//! What would conflict is found first, commit by commit, without a checkout. Then git's own rebase
//! runs: the branch keeps its old commits until the last one is made, and git keeps other
//! worktrees off it. Where it stops, [`crate::merge`] has the place solved.
//!
//! The old commits stay under a ref of ours for a while. A push that replaces them on the remote is
//! only ever the user's press, and only over the commit that was seen there.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use bunshn_protocol::{
    InTheWay, MergeOf, ProtoError, RebaseAsk, RebaseStep, Rebased, Replaces, Request, Response,
    SyncOutcome, ThreadId, UpdateMethod, Workspace,
};
use serde::{Deserialize, Serialize};

use crate::{
    Core,
    branches::{
        Place, commit_of, contains, count, differing, fetch_from, files, plain, refuse_ignored,
        refuse_ignored_of, touches, update_base,
    },
    checkpoint::Output,
    git::{self, LOCAL, NETWORK},
    git_trust,
    merge::{self, Copies, Merging, Phase, Stop},
    stash::Back,
    store::{Store, ThreadCtx, bad, lock, now_ms},
};

type Shared = Arc<Mutex<Store>>;

/// How long the old commits are kept.
const KEPT_MS: i64 = 30 * 24 * 60 * 60 * 1000;
/// Characters of a commit's first line.
const SUBJECT: usize = 80;

/// A rebase that is done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Done {
    pub id: String,
    pub open: Rebased,
    /// Clients hear of it: it can be undone, or waits for a force-push.
    pub live: bool,
    /// The branch's commit before and after, and the one it was put on.
    old: String,
    new: String,
    onto: String,
    /// The branch's commit on the remote, if that has some of the old ones.
    seen: Option<String>,
    at: i64,
}

/// Commits that are kept for a while: before a rebase, or that an undo took off the branch. The id
/// is a UUID that says when, for [`sweep`].
const KEPT: &str = "refs/bunshn/rebased/";

fn kept_ref(id: &str) -> String {
    format!("{KEPT}{id}")
}

// ---- git's rebase ----

/// Where git's rebase waits.
pub struct At {
    pub stop: Stop,
    pub step: RebaseStep,
}

/// Where the rebase of `m` stands in git; `None` if none is under way, or not this one.
pub fn under_way(root: &Path, m: &Merging) -> Result<Option<At>> {
    let dir = root.join(git::ok(root, &["rev-parse", "--git-path", "rebase-merge"])?);
    let read = |name: &str| {
        let text = std::fs::read_to_string(dir.join(name)).ok()?;
        Some(text.trim().to_owned())
    };
    let head = format!("refs/heads/{}", m.open.into);
    if read("head-name").as_ref() != Some(&head)
        || read("orig-head").as_ref() != Some(&m.ours)
        || read("onto").as_ref() != Some(&m.theirs)
    {
        return Ok(None);
    }
    let number = |name| read(name).and_then(|n| n.parse().ok()).unwrap_or(0);
    // None is there while it has not come to a commit yet.
    let commit = commit_of(root, "REBASE_HEAD").unwrap_or_default();
    let short = match commit.is_empty() {
        true => String::new(),
        false => git::ok(root, &["log", "-1", "--format=%h", &commit])?,
    };
    Ok(Some(At {
        step: RebaseStep {
            at: number("msgnum"),
            of: number("end"),
            subject: subject(root, &commit),
        },
        stop: Stop {
            commit,
            label: format!("{short} ("),
        },
    }))
}

/// The branch's commit, if the rebase of `m` was gone through with.
pub fn came_to(root: &Path, m: &Merging) -> Result<Option<String>> {
    if git::busy(root)?.is_some() || git::current_branch(root).as_ref() != Some(&m.open.into) {
        return Ok(None);
    }
    let Some(head) = commit_of(root, "HEAD").filter(|h| *h != m.ours) else {
        return Ok(None);
    };
    Ok(contains(root, &head, &m.theirs)?.then_some(head))
}

/// Whether a remote is known to have `commit`.
pub fn pushed(root: &Path, commit: &str) -> Result<bool> {
    let holds = format!("--contains={commit}");
    let args = ["for-each-ref", "--count=1", &holds, "refs/remotes"];
    Ok(!git::ok(root, &args)?.is_empty())
}

fn subject(root: &Path, commit: &str) -> String {
    let line = match commit {
        "" => String::new(),
        _ => git::ok(root, &["log", "-1", "--format=%s", commit]).unwrap_or_default(),
    };
    line.chars().take(SUBJECT).collect()
}

/// The commits git would make again, oldest first: not those whose change is there already.
fn own_commits(root: &Path, ours: &str, onto: &str) -> Result<Vec<String>> {
    let range = format!("{onto}...{ours}");
    let args = [
        "rev-list",
        "--reverse",
        "--topo-order",
        "--no-merges",
        "--right-only",
        "--cherry-pick",
        &range,
    ];
    Ok(git::ok(root, &args)?.lines().map(str::to_owned).collect())
}

/// The first of `commits` that conflicts when they are made again on `onto`, and its files. Only
/// objects are written.
fn first_conflict(
    root: &Path,
    ours: &str,
    onto: &str,
    commits: &[String],
) -> Result<Option<(RebaseStep, Vec<bunshn_protocol::MergeFile>)>> {
    let mut tree = git::ok(root, &["rev-parse", &format!("{onto}^{{tree}}")])?;
    for (n, commit) in commits.iter().enumerate() {
        // A commit with these files and the parent of the next one: merging the two is what a
        // rebase does, and older git's `merge-tree` has no option for it.
        let parent = format!("{commit}^");
        let args = ["commit-tree", &tree, "-p", &parent, "-m", "x"];
        let tip = git::ok(root, &args)?;
        let args = [
            "merge-tree",
            "--write-tree",
            "--no-messages",
            "-z",
            &tip,
            commit,
        ];
        let out = git::run_git(root, &args, LOCAL)?;
        if !out.ok {
            let files = merge::look_at(root, &tip, commit, (ours, onto))?;
            if files.is_empty() {
                bail!("git merge-tree: {}", out.stderr.trim());
            }
            let step = RebaseStep {
                at: n as u32 + 1,
                of: commits.len() as u32,
                subject: subject(root, commit),
            };
            return Ok(Some((step, files)));
        }
        let made = git::paths(&out.stdout);
        tree = made.into_iter().next().context("git merge-tree")?;
    }
    Ok(None)
}

/// Every file the commits since `onto` changed; `only` is a `--diff-filter`.
fn touched(root: &Path, ours: &str, onto: &str, only: &str) -> Result<BTreeSet<String>> {
    let (filter, range) = (format!("--diff-filter={only}"), format!("{onto}..{ours}"));
    let mut args = vec!["log", "--format=", "--name-only", "--no-renames", "-z"];
    if !only.is_empty() {
        args.push(&filter);
    }
    args.push(&range);
    let out = git::run_git(root, &args, LOCAL)?;
    if !out.ok {
        bail!("git log: {}", out.stderr.trim());
    }
    Ok(git::paths(&out.stdout).into_iter().collect())
}

// ---- how a branch is updated ----

/// The remote-tracking ref a branch follows, and its commit.
fn upstream(root: &Path, branch: &str) -> Option<(String, String)> {
    upstream_under(root, branch, &git_trust::settings(root).ok()?)
}

/// [`upstream`], if it is the same branch on the remote. Another one, such as the base a branch was
/// started from, is never replaced with this branch, and is not where its commits are.
fn own_upstream(root: &Path, branch: &str) -> Option<(String, String)> {
    let settings = git_trust::settings(root).ok()?;
    let theirs = git_trust::value(&settings, &format!("branch.{branch}.merge"))?;
    if theirs != format!("refs/heads/{branch}") {
        return None;
    }
    upstream_under(root, branch, &settings)
}

/// `settings` are those read right before this ([`git::run_git_under`]).
fn upstream_under(
    root: &Path,
    branch: &str,
    settings: &[git_trust::Setting],
) -> Option<(String, String)> {
    let args = [
        "rev-parse",
        "--symbolic-full-name",
        &format!("{branch}@{{upstream}}"),
    ];
    let out = git::run_git_under(root, &args, None, LOCAL, settings).ok()?;
    let full = Some(out.text()).filter(|f| out.ok && f.starts_with("refs/remotes/"))?;
    let commit = commit_of(root, &full)?;
    Some((full, commit))
}

fn remote_name(full: &str) -> String {
    let name = full.trim_start_matches("refs/remotes/");
    name.split('/').next().unwrap_or(name).to_owned()
}

pub enum How {
    /// And why it does, if the project is set to rebase.
    Merge(Option<String>),
    Rebase,
    Ask(RebaseAsk),
}

/// Why the commits of `here` since `onto` must keep their ids.
fn keeps_ids(
    store: &Shared,
    ctx: &ThreadCtx,
    root: &Path,
    here: &str,
    onto: &str,
    base: bool,
) -> Result<Option<String>> {
    let default = git::default_branch(root);
    let default = default
        .as_deref()
        .map(|d| d.strip_prefix("origin/").unwrap_or(d));
    if base && default == Some(here) {
        return Ok(Some(format!("{here} is the default branch")));
    }
    let not = format!("^{onto}");
    if count(root, &["--merges", "HEAD", &not])? > 0 {
        return Ok(Some("the branch has merge commits".to_owned()));
    }
    let mine = git::ok(root, &["var", "GIT_AUTHOR_IDENT"])?;
    let mine = mine.split(['<', '>']).nth(1).unwrap_or_default().to_owned();
    let authors = git::ok(root, &["log", "--format=%ae", "HEAD", &not])?;
    if authors
        .lines()
        .any(|mail| !mail.eq_ignore_ascii_case(&mine))
    {
        // Not who: agents are told this too, and whoever made the commit chose the name in it.
        return Ok(Some("somebody else has commits on the branch".to_owned()));
    }
    let oldest = git::ok(root, &["rev-list", "--reverse", "HEAD", &not])?;
    let Some(oldest) = oldest.lines().next() else {
        return Ok(None);
    };
    let holds = format!("--contains={oldest}");
    let names = [
        "for-each-ref",
        "--format=%(refname:short)",
        &holds,
        "refs/heads",
    ];
    let names = git::ok(root, &names)?;
    let others: BTreeSet<&str> = names.lines().filter(|n| *n != here).collect();
    let mut found = Vec::new();
    for t in lock(store).threads().map_err(plain)? {
        let branch = match &t.workspace {
            Workspace::Worktree { branch, .. } => Some(branch),
            _ => t.branch.as_ref(),
        };
        if t.project_id == ctx.thread.project_id
            && t.workspace != ctx.thread.workspace
            && branch.is_some_and(|b| others.contains(b.as_str()))
        {
            found.push(t.title);
        }
    }
    Ok(match &found[..] {
        [] => None,
        [one] => Some(format!("“{one}” started from this branch")),
        [one, more @ ..] => Some(format!(
            "“{one}” and {} more started from this branch",
            more.len()
        )),
    })
}

/// How `onto` comes into the branch `here`, which has commits of its own.
pub fn how(
    store: &Shared,
    ctx: &ThreadCtx,
    root: &Path,
    here: &str,
    of: MergeOf,
    onto: &str,
    asked: Option<UpdateMethod>,
) -> Result<How> {
    let base = of == MergeOf::Base;
    let set = lock(store).update_method(&ctx.thread.project_id);
    if asked.unwrap_or(set) == UpdateMethod::Merge || !(base || of == MergeOf::Remote) {
        return Ok(How::Merge(None));
    }
    // A rebase is known by its project and branch, and here each thread has its own repository.
    if matches!(ctx.thread.workspace, Workspace::Folder { .. }) {
        let why = "this thread works in a folder of its own";
        return Ok(How::Merge(Some(why.to_owned())));
    }
    let waits = waiting(store, ctx, root, here)?;
    if !base && waits.is_some() {
        return Ok(How::Merge(Some("the branch was rebased here".to_owned())));
    }
    if let Some(why) = keeps_ids(store, ctx, root, here, onto, base)? {
        return Ok(How::Merge(Some(why)));
    }
    let Some((full, there)) = own_upstream(root, here).filter(|_| base) else {
        return Ok(How::Rebase);
    };
    let not = format!("^{onto}");
    let on_remote = count(root, &[&there, &not])?;
    if !contains(root, "HEAD", &there)? {
        // It may be the old commits that a rebase left there.
        return match waits {
            Some(push) if !push.moved => Ok(How::Rebase),
            _ => bail!(
                "{} has commits this branch lacks; pull first",
                remote_name(&full)
            ),
        };
    }
    if asked.is_some() || on_remote == 0 {
        return Ok(How::Rebase);
    }
    Ok(How::Ask(RebaseAsk {
        branch: here.to_owned(),
        remote: remote_name(&full),
        commits: count(root, &["HEAD", &not])?,
        on_remote,
    }))
}

/// The commit the remote's branch was at before it was replaced from elsewhere, if HEAD still
/// stands on that.
fn replaced(root: &Path, full: &str, there: &str) -> Result<Option<String>> {
    if contains(root, "HEAD", there)? {
        return Ok(None);
    }
    // Where it was known to be. Without such a log nothing can be told.
    let args = ["log", "-g", "-n", "50", "--format=%H", full, "--"];
    let Ok(was) = git::ok(root, &args) else {
        return Ok(None);
    };
    for old in was.lines().filter(|o| *o != there) {
        if contains(root, "HEAD", old)? && !contains(root, there, old)? {
            return Ok(Some(old.to_owned()));
        }
    }
    Ok(None)
}

impl Place<'_> {
    /// Rebase the checked-out branch onto the ref `full`. Conflicts are only recorded, unless `m`
    /// is what was found before.
    pub fn rebase(
        &self,
        of: MergeOf,
        full: &str,
        stash: bool,
        m: Option<Merging>,
    ) -> Result<SyncOutcome> {
        let root = &self.root;
        let new = |files, step| merge::new(&self.ctx, root, of, full, files, step).map_err(plain);
        let mut fresh = new(
            Vec::new(),
            Some(RebaseStep {
                at: 0,
                of: 0,
                subject: String::new(),
            }),
        )?;
        let (ours, theirs) = (fresh.ours.clone(), fresh.theirs.clone());
        let commits = own_commits(root, &ours, &theirs)?;
        let conflict = first_conflict(root, &ours, &theirs, &commits)?;
        let foreseen = conflict.is_some();
        if let Some((step, files)) = conflict {
            if m.is_none() {
                let names = files.iter().map(|f| f.path.clone()).collect();
                merge::found(self.store, &self.ctx, root, of, full, files, Some(step))
                    .map_err(plain)?;
                return Ok(SyncOutcome::Conflicts(names));
            }
            (fresh.open.files, fresh.open.step) = (files, Some(step));
        }
        refuse_ignored(root, &ours, &theirs)?;
        // Files the branch has no more, but had between two of its commits.
        refuse_ignored_of(root, &touched(root, &ours, &theirs, "D")?)?;
        let blocked = self.in_the_way(|_| true)?;
        if !blocked.is_empty() && !stash {
            return Ok(SyncOutcome::Blocked(blocked));
        }
        let mut paths = differing(root, &ours, &theirs, "")?;
        paths.extend(touched(root, &ours, &theirs, "")?);
        paths.extend(fresh.open.files.iter().map(|f| f.path.clone()));
        let paths: Vec<String> = paths.into_iter().collect();
        self.begin(&mut fresh, &paths, &blocked)?;

        let ran = self.git_rebase(&["--merge", "--no-fork-point", "--no-stat", &theirs]);
        let done = self.went(fresh.clone(), ran);
        let now = lock(self.store).merge_in(self.id()).map_err(plain)?;
        let now = now.filter(|m| m.id == fresh.id);
        let why = match (&done, &now) {
            (Err(_), Some(m)) if m.phase == Phase::Starting => done.unwrap_err(),
            (Ok(_), Some(_)) if !foreseen => {
                anyhow::anyhow!("git found conflicts that were not foreseen; merge this time")
            }
            (Ok(_), Some(m)) => {
                let agents = format!(
                    "Note: the user is rebasing {} onto {} in this checkout, and there are \
                     conflicts to solve. Do not commit, and do not continue or abort it: the user \
                     goes on with it.",
                    m.open.into, m.open.from
                );
                if let Err(e) = lock(self.store).tell_agents(self.id(), &agents) {
                    eprintln!("rebase: {}", e.message);
                }
                return done;
            }
            // Over: with success, or only what comes after it failed.
            _ => return done,
        };
        Err(match self.undo_all(now.as_ref().unwrap_or(&fresh)) {
            Ok(left) => why.context(format!("the rebase could not be done, and {left}")),
            Err(undo) => why.context(format!(
                "the rebase was cut off, and could not be undone yet: {undo:#}"
            )),
        })
    }

    fn git_rebase(&self, args: &[&str]) -> Result<Output> {
        // What the user's configuration could add to a plain rebase.
        let mut all = vec![
            "-c",
            "rebase.autoStash=false",
            "-c",
            "rebase.updateRefs=false",
            "-c",
            "rebase.autoSquash=false",
            "-c",
            "rebase.rebaseMerges=false",
            "-c",
            "rerere.enabled=false",
            "-c",
            "merge.conflictStyle=merge",
            "-c",
            "core.editor=true",
            "rebase",
        ];
        all.extend(args);
        git::run_git(&self.root, &all, self.limit)
    }

    /// All of this commit is solved: on to the next one that conflicts, or to the end.
    pub(crate) fn next_commit(&self, m: Merging) -> Result<SyncOutcome> {
        if m.commit.is_none() {
            self.stage_merge(&m)?;
            // Git goes on over new files, but not over these.
            let args = [
                "diff",
                "--name-only",
                "--no-renames",
                "--ignore-submodules",
                "-z",
            ];
            let more = git::paths(&git::run_git(&self.root, &args, LOCAL)?.stdout);
            if !more.is_empty() {
                bail!(
                    "changed, but not part of this commit: {}. A rebase cannot go on over \
                     that: revert those files first, and keep a copy elsewhere of what you need",
                    merge::named(more.iter().map(String::as_str))
                );
            }
            refuse_commands(&self.root)?;
            let ran = self.git_rebase(&["--continue"]);
            return self.went(m, ran);
        }
        let head = came_to(&self.root, &m)?.context("the branch is elsewhere now")?;
        self.over(&m, &head)
    }

    /// Git was at work: record where it stopped, or that it is done, whatever it said.
    fn went(&self, m: Merging, ran: Result<Output>) -> Result<SyncOutcome> {
        let root = &self.root;
        if let Some(head) = came_to(root, &m)? {
            return self.over(&m, &head);
        }
        let said = |ran: Result<Output>| match ran {
            Ok(out) => anyhow::anyhow!("git rebase: {}", out.stderr.trim()),
            Err(e) => e,
        };
        let before = m.rebase.as_ref().map(|s| s.commit.clone());
        match under_way(root, &m)? {
            Some(at) if Some(&at.stop.commit) != before.as_ref() => {
                let m = merge::stopped(root, &m, at)?;
                if m.open.files.is_empty() {
                    return Err(said(ran));
                }
                self.put(&m)?;
                Ok(SyncOutcome::Done)
            }
            _ => Err(said(ran)),
        }
    }

    fn over(&self, m: &Merging, head: &str) -> Result<SyncOutcome> {
        let told = landed(self.store, &self.ctx, &self.root, m, head);
        self.drop_merge(m)?;
        self.return_stash(m)?;
        told.map(|()| SyncOutcome::Done)
    }

    /// Have git take its rebase back, if it is under way. The branch still has its old commits;
    /// those made since are kept too, as an agent can have made some of its own.
    pub(crate) fn abort_rebase(&self, m: &Merging) -> Result<()> {
        let root = &self.root;
        if let Some(head) = commit_of(root, "HEAD").filter(|h| *h != m.theirs && *h != m.ours) {
            self.keep_commit(&head)?;
        }
        if under_way(root, m)?.is_some() {
            self.meanwhile();
            let out = self.git_rebase(&["--abort"]);
            // Git ends the rebase last: once it has, all of it is done, whatever git said.
            let over = under_way(root, m)?.is_none();
            if !over || commit_of(root, "HEAD").as_ref() != Some(&m.ours) {
                bail!("git rebase --abort: {}", out?.stderr.trim());
            }
        }
        if git::current_branch(root).as_ref() != Some(&m.open.into) {
            bail!("{} is not checked out here any more", m.open.into);
        }
        Ok(())
    }

    /// `Request::BringIn`.
    fn bring(&self, of: MergeOf, method: UpdateMethod, mut stash: bool) -> Result<SyncOutcome> {
        let m = lock(self.store).merge_in(self.id()).map_err(plain)?;
        if let Some(m) = m.filter(|m| m.phase != Phase::Found) {
            let going = m.phase == Phase::Open && m.commit.is_none();
            if m.rebase.is_none() || !going || method != UpdateMethod::Merge {
                bail!("conflicts are being solved here; finish or undo that first");
            }
            stash |= m.away.is_some();
            self.undo_all(&m)?;
        }
        if let Some(what) = git::busy(&self.root)? {
            bail!("a {what} is under way here; finish or abort it first");
        }
        match of {
            MergeOf::Base => self.update(Some(method), stash),
            MergeOf::Remote => self.pull(Some(method), stash),
            _ => bail!("only an update or a pull can be done either way"),
        }
    }

    /// Before a pull: the remote's branch was replaced from elsewhere. With no commits of its own
    /// the checkout takes the remote's; `None` if this is an ordinary pull.
    pub fn pull_replaced(&self, full: &str, stash: bool) -> Result<Option<SyncOutcome>> {
        let there = commit_of(&self.root, full).with_context(|| format!("{full} is gone"))?;
        let Some(old) = replaced(&self.root, full, &there)? else {
            return Ok(None);
        };
        let own = count(&self.root, &["HEAD", "--not", &old, &there])?;
        if own > 0 {
            return Ok(Some(SyncOutcome::Replaced(own)));
        }
        self.take(full, &there, None, stash).map(Some)
    }

    /// `Request::TakeRemote`.
    fn take_remote(&self, stash: bool) -> Result<SyncOutcome> {
        let root = &self.root;
        let here = git::current_branch(root).context("check out a branch first")?;
        let (full, there) =
            upstream(root, &here).context("this branch follows none on a remote")?;
        let old = replaced(root, &full, &there)?.context("nothing was replaced there; pull")?;
        let own = count(root, &["HEAD", "--not", &old, &there])?;
        self.take(&full, &there, (own > 0).then_some(&here), stash)
    }

    /// Put the branch at the remote's commit `there`; its own commits stay as a branch named after
    /// `mine`.
    fn take(
        &self,
        full: &str,
        there: &str,
        mine: Option<&String>,
        stash: bool,
    ) -> Result<SyncOutcome> {
        let root = &self.root;
        let old = commit_of(root, "HEAD").context("there are no commits here yet")?;
        let mut kept = None;
        let blocked = self.go_to(there, stash, || {
            let Some(here) = mine else { return Ok(()) };
            let names = std::iter::once(format!("{here}-mine"))
                .chain((2..100).map(|n| format!("{here}-mine-{n}")));
            let free = |n: &String| commit_of(root, &format!("refs/heads/{n}")).is_none();
            let name = names.into_iter().find(free).context("no name is free")?;
            git::ok(root, &["branch", "--no-track", &name, &old])?;
            kept = Some(name);
            Ok(())
        })?;
        if let Some(blocked) = blocked {
            return Ok(SyncOutcome::Blocked(blocked));
        }
        if kept.is_none() {
            let id = uuid::Uuid::now_v7().to_string();
            self.keep_ref(&id, &old);
        }
        let remote = remote_name(full);
        let mut line = format!("Took the branch as it is on {remote} now");
        if let Some(name) = &kept {
            line += &format!("; your commits are on {name}");
        }
        self.tell(line.clone(), &format!("Note: the user pulled. {line}."));
        Ok(SyncOutcome::Done)
    }

    /// Keep a commit that an undo is about to take off the branch.
    pub(crate) fn keep_commit(&self, commit: &str) -> Result<()> {
        let name = kept_ref(&uuid::Uuid::now_v7().to_string());
        git::ok(&self.root, &["update-ref", &name, commit]).map(drop)
    }

    /// Without a record nothing can bring it back in the app, but git can: no error for the user.
    fn keep_ref(&self, id: &str, old: &str) {
        if let Err(e) = git::ok(&self.root, &["update-ref", &kept_ref(id), old]) {
            eprintln!("rebase: {e:#}");
        }
    }

    /// Put the branch at the commit `to`. Uncommitted changes stay if they are not in its way;
    /// else it names them, or with `stash` puts them away meanwhile. `first` runs right before.
    fn go_to(
        &self,
        to: &str,
        stash: bool,
        first: impl FnOnce() -> Result<()>,
    ) -> Result<Option<Vec<InTheWay>>> {
        let root = &self.root;
        let here = git::current_branch(root).context("check out a branch first")?;
        let old = commit_of(root, "HEAD").context("there are no commits here yet")?;
        refuse_ignored(root, &old, to)?;
        let changes = differing(root, &old, to, "")?;
        let blocked = self.in_the_way(|f| touches(&changes, f))?;
        if !blocked.is_empty() && !stash {
            return Ok(Some(blocked));
        }
        // What is staged is in there.
        let index = root.join(git::ok(root, &["rev-parse", "--git-path", "index"])?);
        first()?;
        let away = match blocked.is_empty() {
            true => None,
            false => self.put_away(Some(&here))?,
        };
        let copies = Copies::of(self.store, &uuid::Uuid::now_v7().to_string());
        let paths: Vec<String> = changes.into_iter().collect();
        let staged = std::fs::read(&index);
        let moved = copies.save(root, &paths).and_then(|()| {
            self.meanwhile();
            // Git goes by size and time, and would refuse over a file that was only touched.
            let _ = git::run_git(root, &["update-index", "-q", "--refresh"], self.limit);
            let out = git::run_git(root, &["reset", "-q", "--keep", to], self.limit);
            // Git moves the branch last: once there, all of it is done, whatever git said.
            match commit_of(root, "HEAD").as_deref() == Some(to) {
                true => Ok(()),
                false => bail!("git reset: {}", out?.stderr.trim()),
            }
        });
        if let Err(e) = moved {
            // The branch moves last: some of the files can be the new ones already.
            // Not those that somebody saved meanwhile, over which git refused.
            let mut left = Default::default();
            let back = copies.since(root, to).and_then(|(gits, others)| {
                left = others;
                if gits.is_empty() {
                    return Ok(Vec::new());
                }
                std::fs::write(&index, staged?)?;
                copies.put_back(root, &left)
            });
            match back {
                Ok(wrote) => merge::look_again(root, &wrote),
                Err(undo) => {
                    if let Some(s) = &away {
                        self.keep(s, &[])?;
                    }
                    return Err(e.context(format!(
                        "it was cut off, and some files may be those of {to}: {undo:#}"
                    )));
                }
            }
            copies.forget();
            if let Some(s) = &away {
                self.undo(s)?;
            }
            return Err(match left.is_empty() {
                true => e.context("nothing was changed"),
                false => e.context(format!(
                    "nothing was changed. Saved meanwhile, and left as it is: {}",
                    merge::named(left.iter().map(String::as_str))
                )),
            });
        }
        copies.forget();
        if let Some(s) = &away {
            self.keep(s, &[])?;
        }
        lock(self.store)
            .checkout_moved(self.id(), &here, Some(&old), Some(to), false)
            .map_err(plain)?;
        if let Some(s) = &away
            && let Back::Conflicts(files) = self.bring_back(s)?
        {
            eprintln!("rebase: {} stashed files conflict", files.len());
        }
        Ok(None)
    }

    /// `Request::UndoRebase`.
    fn undo_rebase(&self, stash: bool) -> Result<SyncOutcome> {
        let here = git::current_branch(&self.root).context("check out a branch first")?;
        let done = live(self.store, &self.ctx, &here)?
            .map(|d| d.now(&self.root))
            .transpose()?;
        let done = done.filter(|d| d.open.undo);
        let done = done.context("this rebase cannot be undone any more")?;
        if let Some(blocked) = self.go_to(&done.old, stash, || Ok(()))? {
            return Ok(SyncOutcome::Blocked(blocked));
        }
        let before = {
            let mut s = lock(self.store);
            s.drop_rebase(&done).map_err(plain)?;
            let mut all = s.rebases().map_err(plain)?;
            all.retain(|d| d.open.branch == here && d.open.project_id == done.open.project_id);
            all.into_iter().rfind(|d| d.new == done.old)
        };
        drop_ref(&self.root, &done.id);
        // There was one before it, which is the last one again.
        if let Some(d) = before {
            let d = d.now(&self.root)?;
            lock(self.store).put_rebase(&d).map_err(plain)?;
        }
        let from = &done.open.from;
        self.tell(
            format!("Undid the rebase onto {from}"),
            &format!("Note: the user undid the rebase of {here} onto {from}."),
        );
        Ok(SyncOutcome::Done)
    }
}

// ---- what is left to do after it ----

/// A rebase is done: `head` is the branch's commit now. Keep the old one, and say so.
pub fn landed(store: &Shared, ctx: &ThreadCtx, root: &Path, m: &Merging, head: &str) -> Result<()> {
    let id = &ctx.thread.id;
    lock(store)
        .checkout_moved(id, &m.open.into, Some(&m.ours), Some(head), false)
        .map_err(plain)?;
    let n = keep_old(store, ctx, root, m, head)?;
    let s = |n: u32| if n == 1 { "" } else { "s" };
    let (from, into) = (&m.open.from, &m.open.into);
    let line = match m.open.what {
        MergeOf::Remote => {
            let came = m.open.commits;
            format!("Pulled: {came} commit{}, and your {n} on top", s(came))
        }
        _ => format!("Rebased onto {from}: {n} commit{}", s(n)),
    };
    let changed = differing(root, &m.ours, head, "").map_or(0, |f| f.len() as u32);
    let agents = format!(
        "Note: the user rebased {into} onto {from} in this checkout: its {n} own commits have new \
         ids, and {} changed.",
        files(changed)
    );
    let mut s = lock(store);
    s.note(id, line)
        .and_then(|()| s.tell_agents(id, &agents))
        .map_err(plain)
}

/// Record the commits from before a rebase, and what is to be pushed. Gives how many there are now.
pub fn keep_old(
    store: &Shared,
    ctx: &ThreadCtx,
    root: &Path,
    m: &Merging,
    head: &str,
) -> Result<u32> {
    git::ok(root, &["update-ref", &kept_ref(&m.id), &m.ours])?;
    let n = count(root, &[head, "--not", &m.theirs])?;
    let before = live(store, ctx, &m.open.into)?.and_then(|d| d.seen);
    let there = own_upstream(root, &m.open.into).map(|(_, commit)| commit);
    let seen = match there {
        // More than the user has seen is never replaced.
        Some(there) if before.as_ref() == Some(&there) || contains(root, &m.ours, &there)? => {
            Some(there)
        }
        _ => before,
    };
    let done = Done {
        id: m.id.clone(),
        open: Rebased {
            project_id: ctx.thread.project_id.clone(),
            thread_id: ctx.thread.id.clone(),
            branch: m.open.into.clone(),
            from: m.open.from.clone(),
            commits: n,
            undo: true,
            push: None,
        },
        live: true,
        old: m.ours.clone(),
        new: head.to_owned(),
        onto: m.theirs.clone(),
        seen,
        at: now_ms(),
    };
    lock(store).put_rebase(&done.now(root)?).map_err(plain)?;
    Ok(n)
}

impl Done {
    /// How it stands now, with its branch checked out at `root`.
    fn now(&self, root: &Path) -> Result<Self> {
        let mut d = self.clone();
        let head = commit_of(root, "HEAD").context("there is no commit here")?;
        let there = own_upstream(root, &d.open.branch);
        d.open.push = None;
        if !contains(root, &head, &d.new)? {
            (d.live, d.open.undo) = (false, false);
            return Ok(d);
        }
        d.open.undo = head == d.new && !pushed(root, &d.new)?;
        if let (Some(seen), Some((full, there))) = (&d.seen, there)
            && !contains(root, &head, &there)?
        {
            d.open.push = Some(Replaces {
                remote: remote_name(&full),
                commits: count(root, &[&head, "--not", &d.onto])?,
                on_remote: count(root, &[&there, "--not", &head])?,
                expect: seen.clone(),
                moved: *seen != there,
            });
        }
        d.live = d.open.undo || d.open.push.is_some();
        Ok(d)
    }
}

/// The last rebase of `branch` that something is left to do about.
fn live(store: &Shared, ctx: &ThreadCtx, branch: &str) -> Result<Option<Done>> {
    let mut all = lock(store).rebases().map_err(plain)?;
    all.retain(|d| d.live && d.open.project_id == ctx.thread.project_id && d.open.branch == branch);
    Ok(all.pop())
}

/// What a force-push of `branch`, checked out at `root`, would do.
pub fn waiting(
    store: &Shared,
    ctx: &ThreadCtx,
    root: &Path,
    branch: &str,
) -> Result<Option<Replaces>> {
    match live(store, ctx, branch)? {
        Some(d) => Ok(d.now(root)?.open.push),
        None => Ok(None),
    }
}

/// Look again whether the last rebase of the thread's branch can be undone or must be pushed.
pub fn refresh(store: &Shared, id: &ThreadId) {
    let done = (|| -> Result<()> {
        let ctx = {
            let s = lock(store);
            if s.is_held(id) || !s.rebases().map_err(plain)?.iter().any(|d| d.live) {
                return Ok(());
            }
            s.ctx(id).map_err(plain)?
        };
        let root = PathBuf::from(&ctx.cwd);
        let Some(branch) = git::current_branch(&root) else {
            return Ok(());
        };
        let Some(was) = live(store, &ctx, &branch)? else {
            return Ok(());
        };
        let now = was.now(&root)?;
        let mut s = lock(store);
        if now != was && !s.is_held(id) && s.rebases().map_err(plain)?.contains(&was) {
            s.put_rebase(&now).map_err(plain)?;
        }
        Ok(())
    })();
    if let Err(e) = done {
        eprintln!("rebase: {e:#}");
    }
}

fn drop_ref(root: &Path, id: &str) {
    if let Err(e) = git::ok(root, &["update-ref", "-d", &kept_ref(id)]) {
        eprintln!("rebase: {e:#}");
    }
}

/// When a UUID of ours was made, in Unix ms.
fn made_at(id: &str) -> Option<i64> {
    let (secs, nanos) = uuid::Uuid::parse_str(id).ok()?.get_timestamp()?.to_unix();
    i64::try_from(secs * 1000 + u64::from(nanos) / 1_000_000).ok()
}

/// Let go of commits that were kept long enough.
pub fn sweep(store: &Shared) {
    let (all, projects) = {
        let s = lock(store);
        (s.rebases(), s.projects())
    };
    let (Ok(all), Ok(projects)) = (all, projects) else {
        return;
    };
    let old = now_ms() - KEPT_MS;
    for d in all.iter().filter(|d| d.at < old) {
        let project = projects.iter().find(|p| p.id == d.open.project_id);
        if let Some(folder) = project.and_then(|p| p.folder()) {
            drop_ref(Path::new(folder), &d.id);
        }
        if let Err(e) = lock(store).drop_rebase(d) {
            eprintln!("rebase: {}", e.message);
        }
    }
    // Those of an undo, or of a branch replaced on the remote, have no record.
    for folder in projects.iter().filter_map(|p| p.folder()) {
        let root = Path::new(folder);
        let names = git::ok(root, &["for-each-ref", "--format=%(refname)", KEPT]);
        for id in (names.unwrap_or_default().lines()).filter_map(|n| n.strip_prefix(KEPT)) {
            if made_at(id).is_some_and(|at| at < old) {
                drop_ref(root, id);
            }
        }
    }
}

/// `Request::ForcePush`.
fn force_push(p: &Place<'_>, expect: &str) -> Result<()> {
    let root = &p.root;
    lock(p.store).no_merge(p.id()).map_err(plain)?;
    let here = git::current_branch(root).context("check out a branch first")?;
    let settings = git_trust::settings(root)?;
    let get = |key: &str| {
        let found = git_trust::value(&settings, &format!("branch.{here}.{key}"));
        found.with_context(|| format!("{here} follows no remote"))
    };
    let (remote, theirs) = (get("remote")?, get("merge")?);
    let name = theirs.trim_start_matches("refs/heads/");
    if name != here {
        bail!("{here} follows {remote}/{name}, which is another branch: it is never replaced");
    }
    let push = waiting(p.store, &p.ctx, root, &here)?;
    let push = push.context("there is nothing to replace on the remote")?;
    if push.moved || push.expect != expect {
        bail!("someone pushed to {here} meanwhile; pull first");
    }
    let default = git::default_branch(root);
    if default.is_some_and(|d| d == name || d.strip_prefix("origin/") == Some(name)) {
        bail!("{name} is the default branch");
    }
    if !git::ok(root, &["remote"])?.lines().any(|r| r == remote) {
        bail!("{here} follows no remote");
    }
    let head = commit_of(root, "HEAD").context("there is no commit here")?;
    let out = git::push_over(root, remote, theirs, &head, expect, NETWORK)?;
    if out.ok {
        return Ok(());
    }
    if out.stderr.contains("stale info") {
        fetch_from(root, remote)?;
        bail!("someone pushed to {here} meanwhile; pull first");
    }
    bail!("git push: {}", out.stderr.trim())
}

impl Core {
    pub(crate) async fn rebase_request(&self, req: Request) -> Result<Response, ProtoError> {
        match req {
            Request::BringIn {
                thread_id,
                what,
                method,
                stash,
            } => {
                self.holding(thread_id, move |p| {
                    p.bring(what, method, stash).map(Response::Sync)
                })
                .await
            }
            Request::UndoRebase { thread_id, stash } => {
                self.changing(thread_id, move |p| p.undo_rebase(stash).map(Response::Sync))
                    .await
            }
            Request::TakeRemote { thread_id, stash } => {
                self.changing(thread_id, move |p| p.take_remote(stash).map(Response::Sync))
                    .await
            }
            Request::ForcePush { thread_id, expect } => {
                self.holding(thread_id, move |p| {
                    force_push(p, &expect).map(|()| Response::Ok)
                })
                .await
            }
            _ => Err(bad("not a rebase request")),
        }
    }
}

/// What `BranchList` says of the next update: whether it rebases, and why not if it should.
pub fn plan(
    store: &Shared,
    ctx: &ThreadCtx,
    root: &Path,
    here: &str,
) -> Result<(bool, Option<String>)> {
    if lock(store).update_method(&ctx.thread.project_id) == UpdateMethod::Merge {
        return Ok((false, None));
    }
    let Some((_, full)) = update_base(store, &ctx.thread.id, root, here) else {
        return Ok((false, None));
    };
    let onto = commit_of(root, &full).context("the base is gone")?;
    Ok(match keeps_ids(store, ctx, root, here, &onto, true)? {
        Some(why) => (false, Some(why)),
        None => (true, None),
    })
}

/// An error where the list of what is left of the rebase in `root` has a step that runs a command.
/// Bunshn's own rebase has none: it was written in, and git would run it unasked.
fn refuse_commands(root: &Path) -> Result<()> {
    let args = ["rev-parse", "--path-format=absolute", "--git-path"];
    let todo = git::ok(
        root,
        &[&args[..], &["rebase-merge/git-rebase-todo"]].concat(),
    )?;
    let list = match std::fs::read(todo) {
        Ok(list) => list,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e).context("the list of the rebase cannot be read"),
    };
    let runs = |line: &[u8]| {
        let mut words = line.split(|b| b.is_ascii_whitespace());
        matches!(words.find(|w| !w.is_empty()), Some(b"exec" | b"x"))
    };
    if list.split(|b| *b == b'\n').any(runs) {
        bail!(
            "the rebase has a step that runs a command (exec), so Bunshn does not go on. Finish \
             it in a terminal, or abort it"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;
    use crate::temp::{copy_repo, temp_dir, template};

    /// `mine`, checked out, has two commits of which the second conflicts with `main` in `a.txt`.
    struct Rig {
        repo: PathBuf,
        data: PathBuf,
        store: Shared,
        ctx: ThreadCtx,
    }

    impl Rig {
        fn build(repo: &Path) {
            let run = |args: &[&str]| git::ok(repo, args).unwrap();
            run(&["init", "-q", "-b", "main"]);
            run(&["config", "user.name", "T"]);
            run(&["config", "user.email", "t@localhost"]);
            run(&["config", "core.autocrlf", "false"]);
            let commit = |files: &[(&str, &str)]| {
                for (name, text) in files {
                    std::fs::write(repo.join(name), text).unwrap();
                }
                run(&["add", "."]);
                run(&["commit", "-q", "-m", "x"]);
            };
            commit(&[("a.txt", "a\n"), ("other.txt", "other\n")]);
            run(&["switch", "-q", "-c", "mine"]);
            commit(&[("mine.txt", "mine\n")]);
            commit(&[("a.txt", "mine\n")]);
            run(&["switch", "-q", "main"]);
            commit(&[("a.txt", "main\n"), ("main.txt", "main\n")]);
            run(&["switch", "-q", "mine"]);
        }

        fn new() -> Self {
            let (repo, data) = (temp_dir("rebase-repo"), temp_dir("rebase-data"));
            let mut store = Store::open(&data.join("t.db")).unwrap();
            copy_repo(&template("rebase", Rig::build), &repo);
            let path = repo.to_string_lossy().into_owned();
            let rig = |store, ctx| Rig {
                repo: repo.clone(),
                data: data.clone(),
                store,
                ctx,
            };
            let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let store = Arc::new(Mutex::new(store));
            let ctx = lock(&store).ctx(&p.default_thread_id).unwrap();
            rig(store, ctx)
        }

        fn git(&self, args: &[&str]) -> String {
            git::ok(&self.repo, args).unwrap()
        }

        fn place(&self) -> Place<'_> {
            Place::of(&self.store, self.ctx.clone()).unwrap()
        }

        fn write(&self, name: &str, text: &str) {
            std::fs::write(self.repo.join(name), text).unwrap();
        }

        fn text(&self, name: &str) -> String {
            std::fs::read_to_string(self.repo.join(name)).unwrap_or_else(|_| "-".into())
        }

        /// What a place's `meanwhile` is: an editor saves `name`.
        fn saves(&self, name: &str) -> Option<Box<dyn Fn()>> {
            let at = self.repo.join(name);
            Some(Box::new(move || std::fs::write(&at, "saved\n").unwrap()))
        }

        /// Rebase onto main, up to the conflict.
        fn stop(&self) {
            let place = self.place();
            let full = "refs/heads/main";
            let found = place.rebase(MergeOf::Base, full, false, None).unwrap();
            assert!(matches!(found, SyncOutcome::Conflicts(_)));
            let m = self.open().unwrap();
            let done = place.rebase(MergeOf::Base, full, false, Some(m)).unwrap();
            assert_eq!(done, SyncOutcome::Done);
            assert_eq!(self.open().unwrap().phase, Phase::Open);
        }

        fn open(&self) -> Option<Merging> {
            lock(&self.store).merges().unwrap().pop()
        }

        fn kept(&self) -> String {
            self.git(&["for-each-ref", "--format=%(objectname)", KEPT])
        }

        fn abort(&self) -> Result<Response, ProtoError> {
            self.place()
                .abort_merge()
                .map(|()| Response::Ok)
                .map_err(crate::workspace::git_err)
        }
    }

    /// Git refuses over a changed file, and the user's save a moment before stays.
    #[test]
    fn a_file_saved_while_a_rebase_starts_stays() {
        let rig = Rig::new();
        let head = rig.git(&["rev-parse", "HEAD"]);
        for name in ["other.txt", "mine.txt", "a.txt"] {
            let mut place = rig.place();
            let full = "refs/heads/main";
            place.rebase(MergeOf::Base, full, false, None).unwrap();
            place.meanwhile = rig.saves(name);
            let e = place.rebase(MergeOf::Base, full, false, rig.open());
            let e = format!("{:#}", e.unwrap_err());
            assert!(e.contains("nothing was changed"), "{e}");
            assert_eq!(rig.text(name), "saved\n");
            assert_eq!(rig.git(&["rev-parse", "HEAD"]), head);
            assert_eq!(git::current_branch(&rig.repo).as_deref(), Some("mine"));
            assert_eq!(rig.git(&["status", "--porcelain"]), format!("M {name}"));
            assert!(rig.open().is_none() && git::busy(&rig.repo).unwrap().is_none());
            rig.git(&["checkout", "-q", "--", name]);
        }
    }

    /// The same for "Undo" and for taking the remote's branch.
    #[test]
    fn a_file_saved_while_the_branch_is_put_elsewhere_stays() {
        let rig = Rig::new();
        let (head, to) = (
            rig.git(&["rev-parse", "HEAD"]),
            rig.git(&["rev-parse", "main"]),
        );
        let mut place = rig.place();
        place.meanwhile = rig.saves("a.txt");
        let e = format!("{:#}", place.go_to(&to, false, || Ok(())).unwrap_err());
        assert!(e.contains("left as it is: a.txt"), "{e}");
        assert_eq!(rig.text("a.txt"), "saved\n");
        assert_eq!(rig.git(&["rev-parse", "HEAD"]), head);
        assert_eq!(rig.git(&["status", "--porcelain"]), "M a.txt");
    }

    /// A branch that follows another one, as `git switch -c feature origin/develop` makes it.
    #[test]
    fn only_a_branch_of_the_same_name_is_replaced() {
        let rig = Rig::new();
        let bare = temp_dir("rebase-bare");
        git::ok(&bare, &["init", "-q", "--bare", "-b", "main"]).unwrap();
        rig.git(&["remote", "add", "origin", &bare.to_string_lossy()]);
        rig.git(&["reset", "-q", "--hard", "HEAD~1"]);
        rig.git(&["push", "-q", "-u", "origin", "mine:develop"]);
        let old = rig.git(&["rev-parse", "HEAD"]);
        let place = rig.place();
        let full = "refs/heads/main";
        let done = place.rebase(MergeOf::Base, full, false, None).unwrap();
        assert_eq!(done, SyncOutcome::Done);
        assert_ne!(rig.git(&["rev-parse", "HEAD"]), old);
        let done = lock(&rig.store).rebases().unwrap().pop().unwrap();
        assert_eq!(done.open.push, None);
        let e = format!("{:#}", force_push(&place, &old).unwrap_err());
        assert!(e.contains("follows origin/develop"), "{e}");
        assert_eq!(git::ok(&bare, &["rev-parse", "develop"]).unwrap(), old);
    }

    /// An agent made commits of its own meanwhile: "Undo all" keeps them within reach.
    #[test]
    fn commits_that_an_undo_takes_away_are_kept() {
        let rig = Rig::new();
        let old = rig.git(&["rev-parse", "HEAD"]);
        let more = |name: &str| {
            rig.write("a.txt", "both\n");
            rig.write(name, "more\n");
            rig.git(&["add", "-A"]);
            rig.git(&["commit", "-q", "-m", name]);
            rig.git(&["rev-parse", "HEAD"])
        };
        // While it is under way.
        rig.stop();
        let extra = more("extra.txt");
        rig.abort().unwrap();
        assert_eq!(rig.git(&["rev-parse", "HEAD"]), old);
        assert!(rig.kept().contains(&extra));

        // After the agent went through with it.
        rig.stop();
        rig.write("a.txt", "both\n");
        rig.git(&["add", "-A"]);
        rig.git(&["-c", "core.editor=true", "rebase", "--continue"]);
        let extra = more("extra2.txt");
        rig.abort().unwrap();
        assert_eq!(rig.git(&["rev-parse", "HEAD"]), old);
        assert!(rig.kept().contains(&extra));
    }

    #[test]
    fn merging_instead_keeps_what_was_solved() {
        let rig = Rig::new();
        rig.stop();
        rig.write("a.txt", "solved\n");
        let checkpoints = rig.data.join("checkpoints");
        std::fs::write(&checkpoints, "in the way").unwrap();
        let bring = || rig.place().bring(MergeOf::Base, UpdateMethod::Merge, false);
        let e = format!("{:#}", bring().unwrap_err());
        assert!(e.contains("nothing was undone"), "{e}");
        assert_eq!(rig.text("a.txt"), "solved\n");
        std::fs::remove_file(&checkpoints).unwrap();
        // What comes after the undo is not the point: no base is known here.
        let _ = bring();
        assert_ne!(rig.text("a.txt"), "solved\n");
        let shadow = checkpoints.join(format!("{}.git", rig.ctx.thread.project_id.0));
        let kept = git::ok(&shadow, &["for-each-ref", "--format=%(objectname)"]).unwrap();
        let of = format!("{}:a.txt", kept.trim());
        assert_eq!(git::ok(&shadow, &["show", &of]).unwrap(), "solved");
    }

    #[test]
    fn a_rebase_ended_in_a_terminal_is_dropped_and_no_file_is_touched() {
        let rig = Rig::new();
        rig.stop();
        let m = rig.open().unwrap();
        let mut now = m.clone();
        now.phase = Phase::Undoing;
        lock(&rig.store).update_merge(&m, &now).unwrap();
        merge::recover(&rig.store);
        assert!(rig.open().is_some(), "it is still under way");
        rig.git(&["rebase", "--abort"]);
        rig.write("a.txt", "new work\n");
        assert!(rig.abort().unwrap_err().message.contains("ended outside"));
        assert_eq!(rig.text("a.txt"), "new work\n");
        assert!(rig.open().is_none());
    }

    /// An agent ran `git add -A` with more in the checkout than the commit.
    #[test]
    fn a_rebase_goes_on_with_the_files_of_the_commit_only() {
        let rig = Rig::new();
        rig.stop();
        rig.write("a.txt", "both\n");
        rig.write("new.txt", "of another thread\n");
        rig.write("other.txt", "changed\n");
        rig.git(&["add", "-A"]);
        let e = format!("{:#}", rig.place().finish_merge().unwrap_err());
        assert!(e.contains("not part of this commit: other.txt"), "{e}");
        assert_eq!(rig.text("other.txt"), "changed\n");
        rig.git(&["checkout", "-q", "--", "other.txt"]);
        assert_eq!(rig.place().finish_merge().unwrap(), SyncOutcome::Done);
        let names = rig.git(&["show", "--format=", "--name-only", "HEAD"]);
        assert_eq!(names, "a.txt");
        assert_eq!(rig.git(&["status", "--porcelain"]), "?? new.txt");
    }

    /// Bunshn's own rebase runs no command: a step that does was put in by hand.
    #[test]
    fn a_rebase_with_a_command_in_its_list_does_not_go_on() {
        let rig = Rig::new();
        rig.stop();
        rig.write("a.txt", "both\n");
        let todo = rig.repo.join(".git/rebase-merge/git-rebase-todo");
        for step in ["exec echo > ran", "  x\techo > ran"] {
            std::fs::write(&todo, format!("{step}\n")).unwrap();
            let e = format!("{:#}", rig.place().finish_merge().unwrap_err());
            assert!(e.contains("runs a command"), "{e}");
            assert!(!rig.repo.join("ran").exists());
        }
    }

    /// Windows has no executable bit on disk, and a file in conflict has it only in its sides.
    #[test]
    fn a_solved_file_of_a_commit_stays_executable() {
        let rig = Rig::new();
        rig.git(&["config", "core.filemode", "false"]);
        // From the first commit on, so that each side has it.
        for branch in ["main", "mine"] {
            rig.git(&["switch", "-q", branch]);
            rig.git(&["update-index", "--chmod=+x", "a.txt"]);
            rig.git(&["commit", "-q", "--amend", "--no-edit"]);
        }
        rig.stop();
        rig.write("a.txt", "both\n");
        assert_eq!(rig.place().finish_merge().unwrap(), SyncOutcome::Done);
        assert_eq!(rig.text("a.txt"), "both\n");
        let tree = rig.git(&["ls-tree", "HEAD", "a.txt"]);
        assert!(tree.starts_with("100755"), "{tree}");
    }

    /// Updating a ref runs no hook, wherever the hook comes from.
    #[test]
    fn a_ref_update_runs_no_hook() {
        let mut ran = Vec::new();
        for source in ["hooks folder", "core.hooksPath", "named hook"] {
            let rig = Rig::new();
            let old = made_at_days_ago(31);
            rig.git(&["update-ref", &kept_ref(&old), "HEAD"]);
            rig.git(&["branch", "gone"]);
            let tip = rig.git(&["rev-parse", "HEAD"]);

            let marker = rig.data.join("ran");
            let mark = format!(
                "echo ran > '{}'",
                marker.to_string_lossy().replace('\\', "/")
            );
            if source == "named hook" {
                // Git before 2.54 has none: nothing is proven there.
                let help = git::ok(&rig.repo, &["version"]).unwrap();
                let mut v = help
                    .split([' ', '.'])
                    .skip(2)
                    .map(|n| n.parse().unwrap_or(0));
                if (v.next(), v.next()) < (Some(2u32), Some(54)) {
                    eprintln!("skipped: {help} has no named hooks");
                    continue;
                }
                rig.git(&["config", "hook.named.command", &mark]);
                rig.git(&["config", "hook.named.event", "reference-transaction"]);
            } else {
                let dir = if source == "core.hooksPath" {
                    rig.git(&["config", "core.hooksPath", "hooks"]);
                    rig.repo.join("hooks")
                } else {
                    rig.repo.join(".git/hooks")
                };
                std::fs::create_dir_all(&dir).unwrap();
                let hook = dir.join("reference-transaction");
                std::fs::write(&hook, format!("#!/bin/sh\n{mark}\n")).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let mode = std::fs::Permissions::from_mode(0o755);
                    std::fs::set_permissions(&hook, mode).unwrap();
                }
            }
            // The hook does run when nothing turns it off: otherwise this proves nothing.
            let mut open = std::process::Command::new("git");
            open.args(["update-ref", "refs/bunshn/open", "HEAD"])
                .current_dir(&rig.repo);
            assert!(open.status().unwrap().success());
            std::fs::remove_file(&marker).expect(source);
            let mut check = |what: &str| {
                if std::fs::remove_file(&marker).is_ok() {
                    ran.push(format!("{source}: {what}"));
                }
            };

            rig.git(&["update-ref", "refs/bunshn/test", "HEAD"]);
            check("update-ref");
            rig.git(&["symbolic-ref", "refs/bunshn/sym", "refs/heads/main"]);
            check("symbolic-ref");
            crate::pull::delete_local(&rig.repo, "gone", &tip).unwrap();
            check("delete_local");
            sweep(&rig.store);
            check("sweep");
            let left = rig.git(&[
                "for-each-ref",
                "--format=%(refname)",
                KEPT,
                "refs/heads/gone",
            ]);
            assert_eq!(left, "", "{source}");
        }
        assert_eq!(ran, Vec::<String>::new());
    }

    fn made_at_days_ago(n: i64) -> String {
        let secs = (now_ms() / 1000 - n * 24 * 60 * 60) as u64;
        uuid::Uuid::new_v7(uuid::Timestamp::from_unix(uuid::NoContext, secs, 0)).to_string()
    }

    /// Also those that no record names.
    #[test]
    fn kept_commits_go_after_a_while() {
        let rig = Rig::new();
        let (new, old) = (made_at_days_ago(29), made_at_days_ago(31));
        for id in [&new, &old] {
            rig.git(&["update-ref", &kept_ref(id), "HEAD"]);
        }
        sweep(&rig.store);
        let left = rig.git(&["for-each-ref", "--format=%(refname)", KEPT]);
        assert_eq!(left, kept_ref(&new));
    }

    /// Git is killed at its time limit, but had put the branch there: that is not called undone.
    #[test]
    fn a_branch_that_moved_before_the_time_limit_has_moved() {
        let rig = Rig::new();
        let (old, to) = (
            rig.git(&["rev-parse", "HEAD"]),
            rig.git(&["rev-parse", "main"]),
        );
        rig.write("open.txt", "open");
        let mut place = rig.place();
        place.limit = Duration::ZERO;
        let (repo, there) = (rig.repo.clone(), to.clone());
        place.meanwhile = Some(Box::new(move || {
            git::ok(&repo, &["reset", "-q", "--keep", &there]).unwrap();
        }));
        assert_eq!(place.go_to(&to, false, || Ok(())).unwrap(), None);
        assert_ne!(to, old);
        assert_eq!(rig.git(&["rev-parse", "mine"]), to);
        assert_eq!(rig.text("a.txt"), "main\n");
        assert_eq!(rig.git(&["status", "--porcelain"]), "?? open.txt");
    }

    /// The same for a rebase that git had taken back.
    #[test]
    fn a_rebase_taken_back_before_the_time_limit_is_undone() {
        let rig = Rig::new();
        let old = rig.git(&["rev-parse", "HEAD"]);
        rig.stop();
        let mut place = rig.place();
        let repo = rig.repo.clone();
        place.limit = Duration::ZERO;
        place.meanwhile = Some(Box::new(move || {
            git::ok(&repo, &["rebase", "--abort"]).unwrap();
        }));
        place.abort_merge().unwrap();
        assert_eq!(rig.git(&["rev-parse", "mine"]), old);
        assert_eq!(rig.git(&["status", "--porcelain"]), "");
        assert!(rig.open().is_none());
    }

    /// Git has no time left, and so does not start: branch and files are as before.
    #[test]
    fn a_rebase_that_takes_too_long_changes_nothing() {
        let repo = temp_dir("rebase-repo");
        let run = |args: &[&str]| git::ok(&repo, args).unwrap();
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "T"]);
        run(&["config", "user.email", "t@localhost"]);
        run(&["commit", "-q", "--allow-empty", "-m", "x"]);
        let commit = |name: &str| {
            std::fs::write(repo.join(name), name).unwrap();
            run(&["add", "."]);
            run(&["commit", "-q", "-m", name]);
        };
        run(&["switch", "-q", "-c", "mine"]);
        commit("mine.txt");
        run(&["switch", "-q", "main"]);
        commit("main.txt");
        run(&["switch", "-q", "mine"]);
        std::fs::write(repo.join("open.txt"), "open").unwrap();
        let old = run(&["rev-parse", "HEAD"]);

        let mut store = Store::open(&temp_dir("rebase-data").join("t.db")).unwrap();
        let path = repo.to_string_lossy().into_owned();
        let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let store = Arc::new(Mutex::new(store));
        let ctx = lock(&store).ctx(&p.default_thread_id).unwrap();
        let mut place = Place::of(&store, ctx).unwrap();
        place.limit = Duration::ZERO;
        let e = place.rebase(MergeOf::Base, "refs/heads/main", true, None);
        let e = format!("{:#}", e.unwrap_err());
        assert!(
            e.contains("timed out") && e.contains("nothing was changed"),
            "{e}"
        );
        assert_eq!(git::current_branch(&repo).as_deref(), Some("mine"));
        assert_eq!(run(&["rev-parse", "HEAD"]), old);
        assert_eq!(std::fs::read(repo.join("open.txt")).unwrap(), b"open");
        assert!(!repo.join("main.txt").exists());
        assert_eq!(git::busy(&repo).unwrap(), None);
        assert!(lock(&store).merges().unwrap().is_empty());
        assert_eq!(lock(&store).stashes(&p.id).unwrap(), []);

        run(&["add", "open.txt"]);
        let e = place.go_to(&run(&["rev-parse", "main"]), true, || Ok(()));
        assert!(format!("{:#}", e.unwrap_err()).contains("nothing was changed"));
        assert_eq!(run(&["rev-parse", "HEAD"]), old);
        assert_eq!(run(&["status", "--porcelain"]), "A  open.txt");
        assert_eq!(std::fs::read(repo.join("mine.txt")).unwrap(), b"mine.txt");
        assert_eq!(std::fs::read(repo.join("open.txt")).unwrap(), b"open");
    }
}
