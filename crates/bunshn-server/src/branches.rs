//! Switching and updating the branch of a thread's checkout, and what is stashed on the way.
//!
//! All threads that work in a checkout move together. Nothing here forces, resets or loses a
//! file: changes in the way are named, and put away only when asked (`stash.rs`).

use std::{
    collections::{BTreeSet, HashMap, HashSet},
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, LazyLock, Mutex},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail};
use bunshn_protocol::{
    BranchHolder, BranchInfo, BranchList, DirtyFile, FileDiff, InTheWay, MergeOf, MergeOutcome,
    ProtoError, Request, Response, Stash, StashFate, SwitchTo, SyncOutcome, ThreadId, UpdateMethod,
    Workspace,
};

use crate::{
    Core,
    checkpoint::{Checkpoints, Target, run_with},
    git::{self, LOCAL, NETWORK, WORKTREE_ADD},
    merge,
    rebase::{self, How},
    stash::{self, Back, Vault},
    store::{Doomed, StashState, Store, ThreadCtx, bad, lock, now_ms},
    workspace::{git_err, lock_merges, repo_cwd},
};

type Shared = Arc<Mutex<Store>>;

/// Branches listed; a list is for reading.
const MAX_BRANCHES: usize = 2000;
/// A remote is asked again after this long.
const FETCH_AGAIN: Duration = Duration::from_secs(60);

/// A checkout that is held for a change.
pub(crate) struct Place<'a> {
    pub store: &'a Shared,
    pub ctx: ThreadCtx,
    /// The top folder of the checkout.
    pub root: PathBuf,
    pub vault: Vault,
    /// How long `git switch` may take.
    pub limit: Duration,
    /// What happens between the last look at the files and git's own.
    #[cfg(test)]
    pub meanwhile: Option<Box<dyn Fn()>>,
}

impl Core {
    pub(crate) async fn branch_request(&self, req: Request) -> Result<Response, ProtoError> {
        match req {
            Request::ListBranchesDetailed { thread_id } => {
                return self
                    .blocking_ok(move |store| list(store, &thread_id, None))
                    .await;
            }
            Request::Fetch { thread_id } => {
                return self
                    .blocking_ok(move |store| {
                        let error = fetch(store, &thread_id)?;
                        list(store, &thread_id, error)
                    })
                    .await;
            }
            Request::SwitchBranch {
                thread_id,
                to,
                stash,
            } => {
                self.changing(thread_id, move |p| p.switch(to, stash).map(Response::Sync))
                    .await
            }
            Request::Pull { thread_id, stash } => {
                self.changing(thread_id, move |p| p.pull(None, stash).map(Response::Sync))
                    .await
            }
            Request::UpdateFromBase { thread_id, stash } => {
                self.changing(thread_id, move |p| {
                    p.update(None, stash).map(Response::Sync)
                })
                .await
            }
            Request::RestoreStash { thread_id, id } => {
                self.changing(thread_id, move |p| p.restore(&id).map(Response::Sync))
                    .await
            }
            Request::StashToBranch { thread_id, id } => {
                self.blocking_ok(move |store| stash_to_branch(store, &thread_id, &id))
                    .await
            }
            Request::DropStash { thread_id, id } => {
                self.blocking_ok(move |store| {
                    with_stash(store, &thread_id, &id, |s, _| drop_stash(store, s))?;
                    Ok(Response::Ok)
                })
                .await
            }
            _ => Err(bad("not a branch request")),
        }
    }

    /// Do `work` on the thread's checkout while no agent and no merge is at work there.
    pub(crate) async fn changing(
        &self,
        id: ThreadId,
        work: impl FnOnce(&Place<'_>) -> Result<Response> + Send + 'static,
    ) -> Result<Response, ProtoError> {
        let alone = |p: &Place<'_>| {
            lock(p.store).no_merge(p.id()).map_err(plain)?;
            if let Some(what) = git::busy(&p.root)? {
                bail!("a {what} is under way here; finish or abort it first");
            }
            Ok(())
        };
        self.holding(id, move |p| alone(p).and_then(|()| work(p)))
            .await
    }

    /// Do `work` on the thread's checkout while no agent is at work there.
    pub(crate) async fn holding(
        &self,
        id: ThreadId,
        work: impl FnOnce(&Place<'_>) -> Result<Response> + Send + 'static,
    ) -> Result<Response, ProtoError> {
        let done = self.blocking_ok(move |store| {
            let ctx = lock(store).ctx(&id)?;
            let cwd = repo_cwd(&ctx)?;
            let repo = git::common_dir(&cwd).ok_or_else(|| bad("no repository"))?;
            let turn = lock_merges(&repo);
            let _turn = lock(&turn);
            lock(store).hold_checkout(&id)?;
            let done = (|| {
                // It may have moved while this waited.
                if lock(store).ctx(&id).map_err(plain)?.cwd != ctx.cwd {
                    bail!("the thread has moved; try again");
                }
                work(&Place::of(store, ctx)?)
            })();
            lock(store).release(&id);
            refresh_all(store, &id);
            let threads = lock(store).checkout_threads(&id).unwrap_or_default();
            let held = threads.into_iter().map(|t| t.id).collect();
            Ok((done.map_err(git_err), held))
        });
        let (res, held): (_, Vec<ThreadId>) = done.await?;
        // What was sent to a thread of this checkout meanwhile is queued: nothing else sends it.
        for id in held {
            self.send_queued(&id).await;
        }
        res
    }
}

pub(crate) fn plain(e: ProtoError) -> anyhow::Error {
    anyhow!(e.message)
}

/// Record the git status for all threads of the checkout, read once.
pub(crate) fn refresh_all(store: &Shared, id: &ThreadId) {
    let Ok(ctx) = lock(store).ctx(id) else { return };
    let worktree = matches!(ctx.thread.workspace, Workspace::Worktree { .. });
    let mut status = match git::status(Path::new(&ctx.cwd), worktree) {
        Ok(status) => status,
        Err(e) => return eprintln!("git: status refresh failed: {e:#}"),
    };
    let mut s = lock(store);
    s.name_branch(id, &mut status);
    for t in s.checkout_threads(id).unwrap_or_default() {
        if let Err(e) = s.set_branch(&t.id, status.branch.as_deref()) {
            eprintln!("git: status refresh failed: {}", e.message);
        }
        s.record_git_status(&t.id, status.clone());
    }
    drop(s);
    crate::merge::refresh(store, id);
    rebase::refresh(store, id);
}

/// The worktree a thread is in, as its stashes name it.
pub(crate) fn worktree(ctx: &ThreadCtx) -> Option<&str> {
    match &ctx.thread.workspace {
        Workspace::Worktree { path, .. } => Some(path),
        _ => None,
    }
}

pub(crate) fn files(n: u32) -> String {
    format!("{n} file{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn commit_of(cwd: &Path, name: &str) -> Option<String> {
    let name = format!("{name}^{{commit}}");
    git::ok(cwd, &["rev-parse", "-q", "--verify", &name]).ok()
}

/// Whether the commit `new` has all that `old` has.
pub(crate) fn contains(cwd: &Path, new: &str, old: &str) -> Result<bool> {
    let args = ["merge-base", "--is-ancestor", old, new];
    Ok(git::run_git(cwd, &args, LOCAL)?.ok)
}

pub(crate) fn count(cwd: &Path, args: &[&str]) -> Result<u32> {
    let args = [&["rev-list", "--count"], args].concat();
    git::ok(cwd, &args)?.parse().context("git rev-list")
}

/// The files that differ between two commits; `only` is a `--diff-filter`.
pub(crate) fn differing(cwd: &Path, old: &str, new: &str, only: &str) -> Result<BTreeSet<String>> {
    let filter = format!("--diff-filter={only}");
    let mut args = vec!["diff-tree", "-r", "-z", "--no-renames", "--name-only"];
    if !only.is_empty() {
        args.push(&filter);
    }
    args.extend([old, new]);
    let out = git::run_git(cwd, &args, LOCAL)?;
    if !out.ok {
        bail!("git diff-tree: {}", out.stderr.trim());
    }
    Ok(git::paths(&out.stdout).into_iter().collect())
}

/// Whether `path` is one of `files`, a folder one of them is in, or below one of them.
pub(crate) fn touches(files: &BTreeSet<String>, path: &str) -> bool {
    let below = format!("{path}/");
    files.contains(path)
        || path
            .match_indices('/')
            .any(|(at, _)| files.contains(&path[..at]))
        || (files.range(below.clone()..).next()).is_some_and(|f| f.starts_with(&below))
}

/// Files that git ignores and that writing those at `new` would write over: a stash does not hold them.
fn ignored_in_the_way(root: &Path, new: &BTreeSet<String>) -> Result<Vec<String>> {
    let there = |path: &str| {
        let above = path.match_indices('/').map(|(at, _)| &path[..at]);
        let file_above = above
            .into_iter()
            .find(|dir| std::fs::symlink_metadata(root.join(dir)).is_ok_and(|m| !m.is_dir()));
        let found = std::fs::symlink_metadata(root.join(path)).is_ok();
        file_above
            .or(found.then_some(path))
            .map(|p| p.as_bytes().to_vec())
    };
    let ask: Vec<_> = new.iter().filter_map(|p| there(p)).collect();
    if ask.is_empty() {
        return Ok(Vec::new());
    }
    let mut files = git::ignored(root, &ask)?;
    // A file in place of a folder: git deletes what it ignores there.
    let is_dir = |p: &&String| std::fs::symlink_metadata(root.join(p)).is_ok_and(|m| m.is_dir());
    for dir in new.iter().filter(is_dir) {
        let args = [
            "ls-files",
            "-o",
            "-i",
            "--exclude-standard",
            "-z",
            "--",
            dir,
        ];
        let out = git::run_git(root, &args, LOCAL)?;
        if !out.ok {
            bail!("git ls-files: {}", out.stderr.trim());
        }
        files.extend(git::paths(&out.stdout));
    }
    Ok(files)
}

pub(crate) fn refuse_ignored(root: &Path, old: &str, new: &str) -> Result<()> {
    refuse_ignored_of(root, &differing(root, old, new, "A")?)
}

pub(crate) fn refuse_ignored_of(root: &Path, new: &BTreeSet<String>) -> Result<()> {
    let files = ignored_in_the_way(root, new)?;
    let Some(first) = files.first() else {
        return Ok(());
    };
    let more = match files.len() - 1 {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    bail!("{first}{more}, which git ignores here, would be written over; move it away first")
}

impl Place<'_> {
    pub fn of(store: &Shared, ctx: ThreadCtx) -> Result<Place<'_>> {
        let root = stash::top(Path::new(&ctx.cwd))?;
        let vault = vault(store, &ctx.thread.project_id.0);
        Ok(Place {
            store,
            ctx,
            root,
            vault,
            limit: WORKTREE_ADD,
            #[cfg(test)]
            meanwhile: None,
        })
    }

    /// The user's editor does not wait for us: a test says here what it does.
    pub fn meanwhile(&self) {
        #[cfg(test)]
        if let Some(happens) = &self.meanwhile {
            happens();
        }
    }

    pub fn id(&self) -> &ThreadId {
        &self.ctx.thread.id
    }

    /// A line in the chat of the thread that asked, and a word to all agents of the checkout.
    pub fn tell(&self, line: String, agents: &str) {
        let mut s = lock(self.store);
        let told = s
            .note(self.id(), line)
            .and_then(|()| s.tell_agents(self.id(), agents));
        if let Err(e) = told {
            eprintln!("git: failed to store a note: {}", e.message);
        }
    }

    pub fn switch(&self, to: SwitchTo, stash: bool) -> Result<SyncOutcome> {
        let root = &self.root;
        crate::git_trust::check_inside(root)?;
        let here = git::current_branch(root);
        let head = commit_of(root, "HEAD");
        let (name, target, args) = match to {
            SwitchTo::New(name) => {
                let full = format!("refs/heads/{name}");
                let valid = !name.starts_with('-')
                    && name != "HEAD"
                    && git::run_git(root, &["check-ref-format", &full], LOCAL)?.ok;
                if !valid {
                    bail!("git does not allow a branch to be called {name}");
                }
                if commit_of(root, &full).is_some() || here.as_ref() == Some(&name) {
                    bail!("there is a branch {name} already");
                }
                let args = ["switch", "-c", &name].map(str::to_owned).to_vec();
                (name, None, args)
            }
            SwitchTo::Local(name) => self.existing(name)?,
            SwitchTo::Remote(name) => {
                let remotes = git::ok(root, &["remote"])?;
                let mut remotes: Vec<_> = remotes.lines().collect();
                remotes.sort_by_key(|r| std::cmp::Reverse(r.len()));
                let local = (remotes.iter())
                    .find_map(|r| name.strip_prefix(r)?.strip_prefix('/'))
                    .with_context(|| format!("no remote has a branch {name}"))?
                    .to_owned();
                if commit_of(root, &format!("refs/heads/{local}")).is_some() {
                    self.existing(local)?
                } else {
                    let full = format!("refs/remotes/{name}");
                    let target = commit_of(root, &full)
                        .with_context(|| format!("there is no branch {name}"))?;
                    let args = ["switch", "--no-overwrite-ignore", "-c", &local, "--track"];
                    let mut args = args.map(str::to_owned).to_vec();
                    args.push(full);
                    (local, Some(target), args)
                }
            }
        };
        if here.as_ref() == Some(&name) {
            return Ok(SyncOutcome::Done);
        }
        let mut away = None;
        if let Some(target) = &target {
            let Some(head) = &head else {
                bail!("there are no commits here yet; make a new branch instead");
            };
            if here.is_none() {
                let loose = ["HEAD", "--not", "--branches", "--tags", "--remotes"];
                let n = count(root, &loose)?;
                if n > 0 {
                    bail!("{n} commits here are on no branch; make a new branch of them first");
                }
            }
            refuse_ignored(root, head, target)?;
            if stash {
                away = self.put_away(here.as_deref())?;
            }
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = git::run_git(root, &args, self.limit);
        // Git moves to the branch last: once there, all of it is done, whatever git said.
        if git::current_branch(root).as_ref() != Some(&name) {
            if let Some(s) = away {
                self.undo(&s)?;
            } else if let (Some(head), Some(target)) = (&head, &target) {
                let changes = differing(root, head, target, "")?;
                let blocked = self.in_the_way(|f| touches(&changes, f))?;
                if !blocked.is_empty() {
                    return Ok(SyncOutcome::Blocked(blocked));
                }
            }
            bail!("git switch: {}", out?.stderr.trim());
        }

        let now = commit_of(root, "HEAD");
        let noted = lock(self.store).checkout_moved(
            self.id(),
            &name,
            head.as_deref(),
            now.as_deref(),
            true,
        );
        // The files are out of the checkout, whether the rest could be noted or not.
        if let Some(s) = &away {
            self.keep(s, &[])?;
            self.say_stashed(s);
        }
        noted.map_err(plain)?;
        let from = here.as_deref().unwrap_or("a detached HEAD");
        self.tell(
            format!("Switched to {name}"),
            &format!("Note: the user switched this checkout from {from} to the branch {name}."),
        );
        let place = worktree(&self.ctx);
        let kept = lock(self.store).stashes(&self.ctx.thread.project_id);
        let kept = kept.map_err(plain)?.into_iter().rev();
        // Without a worktree it is the project's checkout, or a folder that only its thread has.
        let here = |s: &Stash| {
            place.is_some()
                || home(self.store, s).is_ok_and(|home| home == Path::new(&self.ctx.cwd))
        };
        let mut mine =
            kept.filter(|s| s.branch == name && s.worktree.as_deref() == place && here(s));
        if let Some(s) = mine.next() {
            // The switch is done, whatever becomes of this.
            if let Err(e) = self.bring_back(&s) {
                self.tell(
                    format!("The files stashed on {name} could not be brought back: {e:#}"),
                    "Note: files the user stashed on this branch are still stashed.",
                );
            }
        }
        Ok(SyncOutcome::Done)
    }

    /// A local branch to switch to, if no other checkout has it.
    fn existing(&self, name: String) -> Result<(String, Option<String>, Vec<String>)> {
        if name.starts_with('-') {
            bail!("{name} is no name to switch to: git takes it for an option");
        }
        let target = commit_of(&self.root, &format!("refs/heads/{name}"))
            .with_context(|| format!("there is no branch {name}"))?;
        let list = branches(self.store, &self.ctx, &self.root)?;
        let held = list.into_iter().find(|b| !b.remote && b.name == name);
        if let Some(holder) = held.and_then(|b| b.held) {
            let place = match holder {
                BranchHolder::Local => "the local checkout".to_owned(),
                BranchHolder::Folder(path) => path,
                BranchHolder::Thread(id) => {
                    let ctx = lock(self.store).ctx(&id).map_err(plain)?;
                    format!("\"{}\"", ctx.thread.title)
                }
            };
            bail!("{name} is checked out in {place}");
        }
        let args = ["switch", "--no-guess", "--no-overwrite-ignore", &name];
        Ok((name.clone(), Some(target), args.map(str::to_owned).to_vec()))
    }

    pub(crate) fn pull(&self, how: Option<UpdateMethod>, stash: bool) -> Result<SyncOutcome> {
        let args = ["rev-parse", "--symbolic-full-name", "@{upstream}"];
        let Ok(full) = git::ok(&self.root, &args) else {
            bail!("this branch follows none on a remote; push it first");
        };
        if let Some(done) = self.pull_replaced(&full, stash)? {
            return Ok(done);
        }
        let here = git::current_branch(&self.root).context("check out a branch first")?;
        let waits = rebase::waiting(self.store, &self.ctx, &self.root, &here)?;
        if waits.is_some_and(|w| !w.moved) {
            bail!("the remote has nothing new, only the commits from before the rebase");
        }
        self.bring_in(MergeOf::Remote, &full, how, stash)
    }

    pub(crate) fn update(&self, how: Option<UpdateMethod>, stash: bool) -> Result<SyncOutcome> {
        let here = git::current_branch(&self.root).context("check out a branch first")?;
        let Some((_, full)) = update_base(self.store, self.id(), &self.root, &here) else {
            bail!("no other branch is known to update {here} from");
        };
        self.bring_in(MergeOf::Base, &full, how, stash)
    }

    /// Merge the ref `full` into the branch that is checked out, or rebase that if `how` or else the
    /// project says so. Move straight forward if that is all there is to do.
    pub fn bring_in(
        &self,
        of: MergeOf,
        full: &str,
        how: Option<UpdateMethod>,
        stash: bool,
    ) -> Result<SyncOutcome> {
        let what = merge::what(of, &merge::short(full));
        let root = &self.root;
        let here = git::current_branch(root).context("check out a branch first")?;
        let old = commit_of(root, "HEAD").context("there are no commits here yet")?;
        let new = commit_of(root, full).with_context(|| format!("{full} is gone"))?;
        if contains(root, &old, &new)? {
            return Ok(SyncOutcome::Done);
        }
        let forward = contains(root, &new, &old)?;
        let mut why = None;
        if !forward {
            match rebase::how(self.store, &self.ctx, root, &here, of, &new, how)? {
                How::Rebase => return self.rebase(of, full, stash, None),
                How::Ask(ask) => return Ok(SyncOutcome::OnRemote(ask)),
                How::Merge(because) => why = because,
            }
            let conflicts = merge::look(root, &new)?;
            if !conflicts.is_empty() {
                let names = conflicts.iter().map(|f| f.path.clone()).collect();
                merge::found(self.store, &self.ctx, root, of, full, conflicts, None)
                    .map_err(plain)?;
                return Ok(SyncOutcome::Conflicts(names));
            }
        }
        refuse_ignored(root, &old, &new)?;
        let changes = differing(root, &old, &new, "")?;
        let blocked = self.in_the_way(|f| !forward || touches(&changes, f))?;
        // Before anything is put away: from there on, each way out brings it back or keeps it.
        let commits = count(root, &[&new, "--not", &old])?;
        let mut away = None;
        if !blocked.is_empty() {
            if !stash {
                return Ok(SyncOutcome::Blocked(blocked));
            }
            away = self.put_away(Some(&here))?;
        }
        let done = git::merge_own(root, full);
        let (commit, n) = match (done, commit_of(root, "HEAD")) {
            (Ok(MergeOutcome::Merged { commit, files }), _) => (commit, files),
            // Merged, and what failed came after.
            (Err(_), Some(now)) if now != old && contains(root, &now, &new).unwrap_or(false) => {
                let files = differing(root, &old, &now, "").map_or(0, |f| f.len() as u32);
                (now, files)
            }
            (other, _) => {
                if let Some(s) = away {
                    self.undo(&s)?;
                }
                return Ok(match other? {
                    MergeOutcome::Conflicts(files) => SyncOutcome::Conflicts(files),
                    _ => SyncOutcome::Done,
                });
            }
        };
        let noted =
            lock(self.store).checkout_moved(self.id(), &here, Some(&old), Some(&commit), false);
        if let Some(s) = &away {
            self.keep(s, &[])?;
        }
        noted.map_err(plain)?;
        let s = if commits == 1 { "" } else { "s" };
        let mut came = format!("{what}: {commits} commit{s}, {}", files(n));
        if let Some(why) = why {
            came += &format!(". Merged, not rebased: {why}");
        }
        let agents = format!("Note: the user updated {here} in this checkout. {came}.");
        self.tell(came, &agents);
        if let Some(s) = away
            && let Err(e) = self.bring_back(&s)
        {
            bail!("{what}, but the stashed files could not be brought back: {e:#}");
        }
        Ok(SyncOutcome::Done)
    }

    /// The changed files that `matter`, and which other thread changed them last.
    pub fn in_the_way(&self, matter: impl Fn(&str) -> bool) -> Result<Vec<InTheWay>> {
        let mut found = stash::changed(&self.root)?;
        found.retain(|f| matter(&f.path));
        let whose = self.whose(&found).unwrap_or_else(|e| {
            eprintln!("git: cannot tell whose files these are: {e:#}");
            HashMap::new()
        });
        Ok(found
            .into_iter()
            .map(|file| InTheWay {
                thread: whose.get(&file.path).cloned(),
                file,
            })
            .collect())
    }

    fn whose(&self, files: &[DirtyFile]) -> Result<HashMap<String, ThreadId>> {
        let threads = lock(self.store).checkout_threads(self.id());
        if threads.map_err(plain)?.len() < 2 {
            return Ok(HashMap::new());
        }
        let last = self.authors(files)?.into_iter().filter_map(|(path, ids)| {
            let last = ids.into_iter().next()?;
            (last != *self.id()).then_some((path, last))
        });
        Ok(last.collect())
    }

    /// The threads of this checkout whose turns changed these files, the last one first.
    pub fn authors(&self, files: &[DirtyFile]) -> Result<HashMap<String, Vec<ThreadId>>> {
        let mut whose = HashMap::new();
        if files.is_empty() {
            return Ok(whose);
        }
        let cp = lock(self.store).checkpoints();
        let turns = lock(self.store).turns_beside(self.id()).map_err(plain)?;
        let pairs: Vec<_> = (turns.iter())
            .map(|(_, before, after)| (before.as_str(), after.as_str()))
            .collect();
        let changed = cp.changed_between(&self.ctx.thread.project_id.0, &pairs)?;
        // Snapshots name files from the project's folder, git from the top of the checkout.
        let prefix = git::ok(Path::new(&self.ctx.cwd), &["rev-parse", "--show-prefix"])?;
        let mut by: HashMap<&str, Vec<ThreadId>> = HashMap::new();
        for ((thread, ..), names) in turns.iter().zip(&changed) {
            for name in names {
                let ids = by.entry(name).or_default();
                if !ids.contains(thread) {
                    ids.push(thread.clone());
                }
            }
        }
        for f in files {
            let name = f.path.strip_prefix(&prefix).unwrap_or(&f.path);
            if let Some(ids) = by.get(name) {
                whose.insert(f.path.clone(), ids.clone());
            }
        }
        Ok(whose)
    }

    /// Put all changes of the checkout away. Until [`Self::keep`] or [`Self::undo`] a server that
    /// starts again takes it that the step was cut off.
    pub fn put_away(&self, branch: Option<&str>) -> Result<Option<Stash>> {
        let Some(stash) = self.copy_away(branch, None)? else {
            return Ok(None);
        };
        self.clear_away(&stash)?;
        Ok(Some(stash))
    }

    /// The first half of [`Self::put_away`]: a copy of the changes, or of `only` these. Nothing is
    /// changed in the checkout.
    pub fn copy_away(
        &self,
        branch: Option<&str>,
        only: Option<&BTreeSet<String>>,
    ) -> Result<Option<Stash>> {
        let branch = branch.context("check out a branch before you stash")?;
        let cp = lock(self.store).checkpoints();
        if let Err(e) = cp.keep(&self.ctx.target(), self.id()) {
            eprintln!("checkpoint: before a stash: {e:#}");
        }
        let id = uuid::Uuid::now_v7().to_string();
        let Some(files) = self.vault.save_of(&id, &self.root, only)? else {
            return Ok(None);
        };
        let stash = Stash {
            id: id.clone(),
            project_id: self.ctx.thread.project_id.clone(),
            thread_id: self.id().clone(),
            branch: branch.to_owned(),
            worktree: worktree(&self.ctx).map(str::to_owned),
            created_at: now_ms(),
            files,
            conflicts: Vec::new(),
        };
        let added = lock(self.store).add_stash(&stash);
        if let Err(e) = added {
            self.vault.forget(&id)?;
            return Err(plain(e));
        }
        Ok(Some(stash))
    }

    /// The second half: the changes leave the checkout. After an error all of them are there, and
    /// the stash is gone or says why it is not.
    pub fn clear_away(&self, stash: &Stash) -> Result<()> {
        match self.vault.clear(&stash.id, &self.root) {
            Ok(true) => Ok(()),
            Ok(false) => {
                drop_stash(self.store, stash).map_err(plain)?;
                bail!("a file changed meanwhile; try again")
            }
            Err(e) => {
                self.undo(stash)?;
                Err(e)
            }
        }
    }

    /// Bring back what [`Self::put_away`] took, as what it was for did not happen.
    pub fn undo(&self, stash: &Stash) -> Result<()> {
        let why = match self.vault.restore(&stash.id, &self.root, || Ok(())) {
            Ok(Back::Done) => return drop_stash(self.store, stash).map_err(plain),
            Ok(Back::Conflicts(files)) => {
                self.keep(stash, &files)?;
                format!("{} changed meanwhile", files.join(", "))
            }
            Err(e) => {
                self.keep(stash, &[])?;
                format!("{e:#}")
            }
        };
        bail!("it failed, and the changed files are now in a stash: {why}")
    }

    pub fn keep(&self, stash: &Stash, conflicts: &[String]) -> Result<()> {
        lock(self.store)
            .set_stash(&stash.id, StashState::Kept, conflicts)
            .map_err(plain)
    }

    fn say_stashed(&self, s: &Stash) {
        let what = format!("Stashed {} on {}", files(s.files), s.branch);
        let agents = format!(
            "Note: the user put the uncommitted changes of this checkout away ({} on {}). They \
             come back when the user returns to that branch.",
            files(s.files),
            s.branch
        );
        self.tell(what, &agents);
    }

    /// Bring a stash back. With conflicts it stays, and names them.
    pub fn bring_back(&self, stash: &Stash) -> Result<Back> {
        let begin = || {
            lock(self.store)
                .set_stash(&stash.id, StashState::BringingBack, &[])
                .map_err(plain)
        };
        let back = match self.vault.restore(&stash.id, &self.root, begin) {
            Ok(back) => back,
            Err(e) => {
                self.keep(stash, &[])?;
                return Err(e);
            }
        };
        match &back {
            Back::Conflicts(files) => self.keep(stash, files)?,
            Back::Done => {
                drop_stash(self.store, stash).map_err(plain)?;
                let what = format!("Brought back {}", files(stash.files));
                let agents = format!(
                    "Note: {} that the user had stashed on {} are back in this checkout, \
                     uncommitted.",
                    files(stash.files),
                    stash.branch
                );
                self.tell(what, &agents);
            }
        }
        Ok(back)
    }

    fn restore(&self, id: &str) -> Result<SyncOutcome> {
        let stash = self.stash_here(id)?;
        Ok(match self.bring_back(&stash)? {
            Back::Done => SyncOutcome::Done,
            Back::Conflicts(files) => SyncOutcome::Conflicts(files),
        })
    }

    /// The stash `id`, if this is the checkout it comes back in.
    pub fn stash_here(&self, id: &str) -> Result<Stash> {
        let stash = find(self.store, &self.ctx, id).map_err(plain)?;
        // Where a server that is cut off now would go on.
        if home(self.store, &stash)? != Path::new(&self.ctx.cwd) {
            bail!("this stash belongs to another checkout; bring it back in its own thread");
        }
        Ok(stash)
    }
}

/// Where a stash comes back: where it was taken, or where its thread is once that is gone.
fn home(store: &Shared, stash: &Stash) -> Result<PathBuf> {
    let ctx = lock(store).ctx(&stash.thread_id).map_err(plain)?;
    Ok(PathBuf::from(match &stash.worktree {
        None => ctx.project_path,
        Some(path) if Path::new(path).join(".git").exists() => path.clone(),
        Some(_) => ctx.cwd,
    }))
}

pub(crate) fn vault(store: &Shared, project_id: &str) -> Vault {
    Vault::new(lock(store).data_dir(), project_id)
}

/// A stash of the thread's project.
pub(crate) fn find(store: &Shared, ctx: &ThreadCtx, id: &str) -> Result<Stash, ProtoError> {
    let all = lock(store).stashes(&ctx.thread.project_id)?;
    let found = all.into_iter().find(|s| s.id == id);
    found.ok_or_else(|| bad("this stash is gone"))
}

/// Delete a stash: its row first, as a row without files could not be brought back.
pub(crate) fn drop_stash(store: &Shared, stash: &Stash) -> Result<(), ProtoError> {
    lock(store).delete_stash(&stash.project_id, &stash.id)?;
    if let Err(e) = vault(store, &stash.project_id.0).forget(&stash.id) {
        eprintln!("stash: files left behind: {e:#}");
    }
    Ok(())
}

/// Do `work` with a stash that nothing else is bringing back meanwhile, in the folder whose
/// repository it was taken in.
fn with_stash<T>(
    store: &Shared,
    thread_id: &ThreadId,
    id: &str,
    work: impl FnOnce(&Stash, &Path) -> Result<T, ProtoError>,
) -> Result<T, ProtoError> {
    let ctx = lock(store).ctx(thread_id)?;
    let of = find(store, &ctx, id)?.thread_id;
    let project = PathBuf::from(lock(store).ctx(&of)?.project_path);
    let turn = git::common_dir(&project).map(|repo| lock_merges(&repo));
    let _turn = turn.as_ref().map(|t| lock(t));
    let solved = |m: &merge::Merging| m.solves(id);
    if lock(store).merges()?.iter().any(solved) {
        return Err(bad(
            "the conflicts of this stash are being solved; finish or undo that first",
        ));
    }
    work(&find(store, &ctx, id)?, &project)
}

fn stash_to_branch(store: &Shared, id: &ThreadId, stash: &str) -> Result<Response, ProtoError> {
    let (name, n) = with_stash(store, id, stash, |s, project| {
        Ok((into_branch(store, s, project)?, s.files))
    })?;
    lock(store).note(id, format!("Kept {} as the branch {name}", files(n)))?;
    Ok(Response::Branches(vec![name]))
}

/// Make a stash a commit on a branch of its own, and delete it.
fn into_branch(store: &Shared, s: &Stash, project: &Path) -> Result<String, ProtoError> {
    let prefix = lock(store).branch_prefix();
    let of = s.branch.strip_prefix(&prefix).unwrap_or(&s.branch);
    let name = format!("{prefix}stash-{}", git::slugify(of));
    let name = vault(store, &s.project_id.0)
        .to_branch(&s.id, project, &name, &s.branch)
        .map_err(git_err)?;
    drop_stash(store, s)?;
    Ok(name)
}

/// The stashes of threads about to be deleted: refused without an answer.
pub fn settle(store: &Shared, doomed: &Doomed, fate: Option<StashFate>) -> Result<(), ProtoError> {
    match fate {
        Some(StashFate::Delete) => Ok(()),
        Some(StashFate::KeepAsBranch) => {
            for s in &doomed.stashes {
                let project = lock(store).ctx(&s.thread_id)?.project_path;
                into_branch(store, s, Path::new(&project))
                    .map_err(|e| bad(format!("nothing was deleted: {}", e.message)))?;
            }
            Ok(())
        }
        None => {
            // One left half way is in no list: it has to be there to be asked about.
            let unfinished = lock(store).unfinished_stashes()?;
            for (s, _) in unfinished {
                if doomed.ids.contains(&s.thread_id) {
                    lock(store).set_stash(&s.id, StashState::Kept, &s.conflicts)?;
                }
            }
            let on: Vec<String> = (doomed.stashes.iter())
                .map(|s| format!("{} on {}", files(s.files), s.branch))
                .collect();
            Err(bad(format!(
                "there are stashed changes: {}. The user has to choose what becomes of them",
                on.join(", ")
            )))
        }
    }
}

/// Clear up after deleted threads, whose rows are gone.
pub fn forget(store: &Shared, doomed: &Doomed) {
    for s in &doomed.stashes {
        if let Err(e) = vault(store, &s.project_id.0).forget(&s.id) {
            eprintln!("stash: files left behind: {e:#}");
        }
    }
    let gone = doomed.project.as_ref().map(|p| &p.id);
    let told: HashSet<_> = (doomed.stashes.iter().map(|s| &s.project_id))
        .filter(|p| Some(*p) != gone)
        .collect();
    for project in told {
        if let Err(e) = lock(store).tell_stashes(project) {
            eprintln!("stash: {}", e.message);
        }
    }
}

/// Finish or undo what the last server was stopped in the middle of. Before any agent runs.
pub fn recover(store: &Shared) {
    let cut_off = match lock(store).unfinished_stashes() {
        Ok(all) => all,
        Err(e) => return eprintln!("stash: {}", e.message),
    };
    for (stash, state) in cut_off {
        let back = || -> Result<Back> {
            let home = home(store, &stash)?;
            // Off this branch the switch had happened, and only the note of it is missing.
            if state == StashState::PuttingAway
                && git::current_branch(&home).as_ref() != Some(&stash.branch)
            {
                return Ok(Back::Conflicts(Vec::new()));
            }
            vault(store, &stash.project_id.0).restore(&stash.id, &home, || Ok(()))
        };
        let done = match back() {
            Ok(Back::Done) => drop_stash(store, &stash),
            Ok(Back::Conflicts(files)) => {
                lock(store).set_stash(&stash.id, StashState::Kept, &files)
            }
            Err(e) => {
                eprintln!("stash: {e:#}");
                lock(store).set_stash(&stash.id, StashState::Kept, &[])
            }
        };
        if let Err(e) = done {
            eprintln!("stash: {}", e.message);
        }
    }
}

/// `DiffScope::Stash`.
pub fn diff(
    store: &Mutex<Store>,
    thread_id: &ThreadId,
    id: &str,
) -> Result<Vec<FileDiff>, ProtoError> {
    let (known, vault) = {
        let s = lock(store);
        let project = s.ctx(thread_id)?.thread.project_id;
        let vault = Vault::new(s.data_dir(), &project.0);
        (s.stashes(&project)?, vault)
    };
    if !known.iter().any(|s| s.id == id) {
        return Err(bad("this stash is gone"));
    }
    vault.diff(id).map_err(git_err)
}

/// The files that only switches and updates changed in the thread's checkout, not its turns.
pub fn brought(
    store: &Mutex<Store>,
    cp: &Checkpoints,
    thread_id: &ThreadId,
    target: &Target,
) -> Result<HashSet<String>> {
    let moves = lock(store).moves(thread_id).map_err(plain)?;
    let mut found = HashSet::new();
    if moves.is_empty() {
        return Ok(found);
    }
    let prefix = git::ok(&target.path, &["rev-parse", "--show-prefix"])?;
    for (old, new) in &moves {
        // Git clears commits away that no branch has any more.
        match differing(&target.path, old, new, "") {
            Ok(names) => found
                .extend((names.iter()).filter_map(|n| Some(n.strip_prefix(&prefix)?.to_owned()))),
            Err(e) => eprintln!("diff: {e:#}"),
        }
    }
    let turns = lock(store).live_turns(thread_id).map_err(plain)?;
    let pairs: Vec<_> = (turns.iter())
        .map(|(before, after)| (before.as_str(), after.as_str()))
        .collect();
    for name in cp.changed_between(&target.project_id, &pairs)?.concat() {
        found.remove(&name);
    }
    Ok(found)
}

/// What `UpdateFromBase` merges: the branch's name, and the ref, the remote's one unless the local
/// one has all of it.
pub(crate) fn update_base(
    store: &Shared,
    id: &ThreadId,
    cwd: &Path,
    here: &str,
) -> Option<(String, String)> {
    let known = lock(store).base_of(id, here);
    let known = known.or_else(|| git::default_branch(cwd))?;
    let there = |full: &str| commit_of(cwd, full).is_some();
    let name = match known.strip_prefix("origin/") {
        Some(name) if there(&format!("refs/remotes/{known}")) => name.to_owned(),
        _ => known,
    };
    let (local, remote) = (
        format!("refs/heads/{name}"),
        format!("refs/remotes/origin/{name}"),
    );
    let full = match (there(&local), there(&remote)) {
        (true, true) if contains(cwd, &local, &remote).unwrap_or(false) => local,
        (_, true) => remote,
        (true, false) => local,
        (false, false) => return None,
    };
    (name != here).then_some((name, full))
}

/// The branches there are, the last changed first; a remote's only where there is no local one.
fn branches(store: &Shared, ctx: &ThreadCtx, root: &Path) -> Result<Vec<BranchInfo>> {
    let args = [
        "for-each-ref",
        "--sort=-committerdate",
        "--format=%(refname)%00%(committerdate:unix)%00%(worktreepath)%00%(symref)",
        "refs/heads",
        "refs/remotes",
    ];
    let out = git::ok(root, &args)?;
    let lines: Vec<Vec<&str>> = out.lines().map(|l| l.split('\0').collect()).collect();
    let local: HashSet<&str> = (lines.iter())
        .filter_map(|l| l[0].strip_prefix("refs/heads/"))
        .collect();
    let same = |a: &str, b: &Path| match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    };
    let threads = lock(store).threads().map_err(plain)?;
    let holder = |path: &str| {
        // An archived thread keeps its worktree; a sub-thread can share its parent's.
        let mut there: Vec<_> = (threads.iter())
            .filter(|t| matches!(&t.workspace, Workspace::Worktree { path: p, .. } if same(path, Path::new(p))))
            .collect();
        there.sort_by_key(|t| (t.archived, t.parent_id.is_some()));
        if let Some(t) = there.first() {
            return BranchHolder::Thread(t.id.clone());
        }
        match stash::top(Path::new(&ctx.project_path)) {
            Ok(top) if same(path, &top) => BranchHolder::Local,
            _ => BranchHolder::Folder(path.to_owned()),
        }
    };
    let mut found = Vec::new();
    for line in &lines {
        let [full, at, path, symref] = line[..] else {
            continue;
        };
        let (name, remote) = match full.strip_prefix("refs/heads/") {
            Some(name) => (name, false),
            None => (full.trim_start_matches("refs/remotes/"), true),
        };
        let plain = name.split_once('/').map_or(name, |(_, n)| n);
        if remote && (!symref.is_empty() || local.contains(plain)) {
            continue;
        }
        found.push(BranchInfo {
            name: name.to_owned(),
            remote,
            at: at.parse::<i64>().unwrap_or(0) * 1000,
            held: (!path.is_empty() && !same(path, root)).then(|| holder(path)),
        });
        if found.len() == MAX_BRANCHES {
            break;
        }
    }
    Ok(found)
}

fn list(
    store: &Shared,
    id: &ThreadId,
    fetch_error: Option<String>,
) -> Result<Response, ProtoError> {
    let ctx = lock(store).ctx(id)?;
    let cwd = repo_cwd(&ctx)?;
    detailed(store, &ctx, &cwd, fetch_error)
        .map(Response::BranchList)
        .map_err(git_err)
}

fn detailed(
    store: &Shared,
    ctx: &ThreadCtx,
    cwd: &Path,
    fetch_error: Option<String>,
) -> Result<BranchList> {
    let root = stash::top(cwd)?;
    let current = git::current_branch(&root);
    let mut list = BranchList {
        empty: commit_of(&root, "HEAD").is_none(),
        busy: git::busy(&root)?.map(str::to_owned),
        branches: branches(store, ctx, &root)?,
        remote: remote_of(&root, current.as_deref()),
        fetch_error,
        ..BranchList::default()
    };
    if let (Some(here), false) = (&current, list.empty) {
        let upstream = ["rev-parse", "--symbolic-full-name", "@{upstream}"];
        if let Ok(full) = git::ok(&root, &upstream) {
            list.behind = count(&root, &[&full, "--not", "HEAD"])?;
            list.ahead = count(&root, &["HEAD", "--not", &full])?;
            // The commits from before a rebase are not news.
            if let Some(push) = rebase::waiting(store, ctx, &root, here)? {
                let old = push.expect.as_str();
                list.behind = count(&root, &[&full, "--not", "HEAD", old])?;
            }
        } else if list.remote.is_some() {
            list.ahead = count(&root, &["HEAD", "--not", "--remotes"])?;
        }
        if let Some((name, full)) = update_base(store, &ctx.thread.id, &root, here) {
            list.base_behind = count(&root, &[&full, "--not", "HEAD"])?;
            list.base = Some(name);
            if list.base_behind > 0 {
                (list.rebases, list.merges_why) = rebase::plan(store, ctx, &root, here)?;
            }
        }
    }
    list.current = current;
    Ok(list)
}

/// The remote the branch follows, else `origin` or the first there is.
fn remote_of(cwd: &Path, branch: Option<&str>) -> Option<String> {
    let all = git::ok(cwd, &["remote"]).ok()?;
    let all: Vec<&str> = all.lines().collect();
    let key = format!("branch.{}.remote", branch.unwrap_or_default());
    let own = git::ok(cwd, &["config", "--get", &key]).unwrap_or_default();
    (all.iter().find(|r| **r == own))
        .or_else(|| all.iter().find(|r| **r == "origin"))
        .or(all.first())
        .map(|r| (*r).to_owned())
}

/// When each repository was last fetched, and what stopped it.
type Fetched = Arc<Mutex<Option<(Instant, Option<String>)>>>;
static FETCHED: LazyLock<Mutex<HashMap<PathBuf, Fetched>>> = LazyLock::new(Mutex::default);

/// Fetch, unless that was just done. Why it failed, if it did.
fn fetch(store: &Shared, id: &ThreadId) -> Result<Option<String>, ProtoError> {
    let cwd = repo_cwd(&lock(store).ctx(id)?)?;
    let Some(remote) = remote_of(&cwd, git::current_branch(&cwd).as_deref()) else {
        return Ok(None);
    };
    let repo = git::common_dir(&cwd).ok_or_else(|| bad("no repository"))?;
    let last = lock(&FETCHED).entry(repo).or_default().clone();
    let mut last = lock(&last);
    if let Some((at, error)) = &*last
        && at.elapsed() < FETCH_AGAIN
    {
        return Ok(error.clone());
    }
    let error = fetch_from(&cwd, &remote).err().map(|e| format!("{e:#}"));
    *last = Some((Instant::now(), error.clone()));
    Ok(error)
}

pub(crate) fn fetch_from(cwd: &Path, remote: &str) -> Result<()> {
    let quiet = git::Quiet::of(cwd)?;
    let args = [
        "-c",
        "core.askPass=",
        "fetch",
        "--quiet",
        "--no-recurse-submodules",
        "--",
        remote,
    ];
    let mut cmd: Command = git::command(cwd, &[&quiet.args()[..], &args].concat());
    quiet.env(&mut cmd, std::env::var("GIT_CONFIG_COUNT").ok());
    // Nobody asked for this, so nothing may ask for a password.
    cmd.env_remove("GIT_ASKPASS")
        .env_remove("SSH_ASKPASS")
        .env("SSH_ASKPASS_REQUIRE", "never");
    let out = run_with(cmd, None, NETWORK)?;
    if out.ok {
        return Ok(());
    }
    // The last lines say what to do in general, the first says what is wrong here.
    let line = out.stderr.lines().find(|l| !l.trim().is_empty());
    let line = line.unwrap_or("git fetch failed").trim();
    let words = line.split(' ').map(|w| {
        let bare = w.trim_matches('\'');
        w.replace(bare, &git::sanitize_url(bare))
    });
    bail!("{}", words.collect::<Vec<_>>().join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::temp::temp_dir;

    /// Git has no time left, and so does not start: the files come back.
    #[test]
    fn a_switch_that_takes_too_long_gives_the_files_back() {
        let repo = temp_dir("switch-repo");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &["config", "user.name", "T"],
            &["config", "user.email", "t@localhost"],
            &["commit", "-q", "--allow-empty", "-m", "x"],
            &["branch", "fix"],
        ] {
            git::ok(&repo, args).unwrap();
        }
        std::fs::write(repo.join("new.txt"), "open").unwrap();
        let mut store = Store::open(&temp_dir("switch-data").join("t.db")).unwrap();
        let path = repo.to_string_lossy().into_owned();
        let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let store = Arc::new(Mutex::new(store));
        let ctx = lock(&store).ctx(&p.default_thread_id).unwrap();
        let mut place = Place::of(&store, ctx).unwrap();
        place.limit = Duration::ZERO;
        let e = place.switch(SwitchTo::Local("fix".into()), true);
        assert!(format!("{:#}", e.unwrap_err()).contains("timed out"));
        assert_eq!(git::current_branch(&repo).as_deref(), Some("main"));
        assert_eq!(std::fs::read(repo.join("new.txt")).unwrap(), b"open");
        assert!(lock(&store).unfinished_stashes().unwrap().is_empty());
        assert_eq!(lock(&store).stashes(&p.id).unwrap(), []);
    }
}
