//! Moving a thread, with its changes and its session, to a worktree of its own and back to the
//! local checkout. Only a press of the user does it: no agent tool leads here.
//!
//! To a worktree: the chosen files are copied (`stash.rs`), the worktree is made from the same
//! commit, the copies go there and are compared, and only then do the files leave the local
//! checkout. All before [`Store::arrived`] is undone when something fails.
//!
//! Back: the worktree's changes are put away, the local checkout is switched to its branch or
//! merges that, and the changes come back there. Once the branch has landed there is only the way
//! forward: changes that do not fit stay in a stash that the user sees. The worktree goes last,
//! without force, so git itself refuses while anything uncommitted is left in it.
//!
//! The record of a move is written before the first step that needs it. The next server start
//! undoes or finishes what was cut off.

use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use anyhow::{Context, Result, bail};
use bunshn_protocol::{
    MergeOf, MoveFile, MovePreview, MoveTo, ProtoError, Response, Stash, SwitchTo, SyncOutcome,
    Thread, ThreadId, UpdateMethod, Workspace,
};
use serde::{Deserialize, Serialize};

use crate::{
    Core,
    branches::{
        Place, commit_of, contains, count, drop_stash, files, plain, refresh_all,
        refuse_ignored_of, vault,
    },
    git::{self, LOCAL, WORKTREE_ADD},
    merge, setup,
    stash::{self, Back},
    store::{StashState, Store, ThreadCtx, bad, lock},
    workspace::{git_err, lock_merges, repo_cwd},
};

type Shared = Arc<Mutex<Store>>;

/// Ignored files that are listed, so that all fits in an answer, and the largest new file whose
/// lines are counted.
const MAX_IGNORED: usize = 50_000;
const MAX_COUNTED: u64 = 2 * 1024 * 1024;

/// A move that is under way.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Moving {
    pub id: String,
    /// The one the user moves, then those that move along.
    pub threads: Vec<ThreadId>,
    /// The project's folder, and the worktree that is made or left.
    project: String,
    path: String,
    /// The worktree's branch, and the commit that is on.
    branch: String,
    tip: String,
    kind: Kind,
    /// The changes on their way.
    stash: Option<Stash>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Kind {
    /// Git may be making the worktree, or was stopped at that.
    Making,
    There,
    Switch,
    Merge,
    /// All is done, but the worktree's folder is still there.
    Leaving,
}

impl Moving {
    /// The worktree the threads leave.
    pub fn from(&self) -> Option<&str> {
        (self.kind != Kind::There).then_some(&self.path)
    }
}

/// How a move ends: see [`Store::arrived`].
pub struct Arrived<'a> {
    pub worktree: Option<&'a str>,
    pub branch: &'a str,
    /// What a new branch was started from.
    pub base: Option<&'a str>,
    /// The commits before and after, if the threads' branch was merged into another.
    pub merged: Option<(&'a str, &'a str)>,
    /// The id of a stash whose files are where they belong.
    pub stash: Option<&'a str>,
    /// The record that stays, if something is left to do.
    pub leaves: Option<Moving>,
    /// For the chat, and for the agents.
    pub line: String,
    pub agents: String,
}

/// Asked between the steps; tests stop a move there.
type Step<'a> = &'a dyn Fn(&str) -> Result<()>;

/// A move whose checkouts are held.
struct Held {
    threads: Vec<ThreadId>,
    /// The threads held for it: one of each checkout.
    held: Vec<ThreadId>,
    /// The worktree that is left.
    leaves: Option<String>,
}

enum Begun {
    /// Nothing was done.
    Out(SyncOutcome),
    Go(Held),
}

impl Core {
    pub(crate) async fn preview_move(&self, id: ThreadId) -> Result<Response, ProtoError> {
        let going = self.terminals.runs.going();
        let open = self.terminals.open_threads();
        self.blocking_ok(move |store| {
            let (mut found, moves) = preview(store, &id)?;
            let stops = going.into_iter().filter(|(t, _)| moves.contains(t));
            found.stops = stops.map(|(_, command)| command).collect();
            found.terminal = open.iter().any(|t| moves.contains(t));
            Ok(Response::MovePreview(found))
        })
        .await
    }

    pub(crate) async fn move_thread(
        &self,
        id: ThreadId,
        to: MoveTo,
        stash: bool,
    ) -> Result<Response, ProtoError> {
        let (me, what) = (id.clone(), to.clone());
        let begun = self.blocking_ok(move |store| begin(store, &me, &what, stash));
        let held = match begun.await? {
            Begun::Out(outcome) => return Ok(Response::Sync(outcome)),
            Begun::Go(held) => held,
        };
        if held.leaves.is_some() {
            // Nothing is copied into the worktree any more while its files leave.
            let threads = held.threads.clone();
            let halted = self
                .blocking_ok(move |store| threads.iter().try_for_each(|t| setup::halt(store, t)));
            if let Err(e) = halted.await {
                self.let_go(&held, None).await?;
                return Err(e);
            }
        }
        let mut ending = Vec::new();
        for t in &held.threads {
            ending.extend(self.end_session(t).await);
        }
        crate::job::Ending::gone(ending).await;
        if let Some(path) = &held.leaves {
            // What runs there writes files, and Windows deletes no folder that is in use.
            self.close_all_of(&held.threads);
            self.lsp.close_root(Path::new(path)).await;
        }
        let (me, threads) = (id.clone(), held.threads.clone());
        let done =
            self.blocking_ok(move |store| work(store, &me, &threads, &to, stash, &|_| Ok(())));
        let done = done.await;
        if matches!(done, Ok(SyncOutcome::Done)) {
            match &held.leaves {
                None => self.close_all_of(&held.threads),
                Some(_) => {
                    // The folder goes only once every session is in the new one.
                    let mut followed = true;
                    for t in &held.threads {
                        let ctx = lock(&self.store).ctx(t);
                        if let Ok(ctx) = ctx
                            && ctx.session_id.is_some()
                        {
                            followed &= self.follow(ctx).await;
                        }
                    }
                    let me = id.clone();
                    let left = self.blocking_ok(move |store| {
                        leave(store, &me, followed);
                        Ok(())
                    });
                    let _ = left.await;
                }
            }
        }
        let new = held.leaves.is_none() && matches!(done, Ok(SyncOutcome::Done));
        self.let_go(&held, new.then_some(id)).await?;
        done.map(Response::Sync)
    }

    /// The checkouts are free again. The worktree that `new` just got is made ready before
    /// anything is sent to it.
    async fn let_go(&self, held: &Held, new: Option<ThreadId>) -> Result<(), ProtoError> {
        let ids = held.held.clone();
        let queued = self.blocking_ok(move |store| {
            let mut all = Vec::new();
            for id in &ids {
                lock(store).release(id);
            }
            // Not before: no command runs in a checkout that is held.
            if let Some(id) = &new
                && let Err(e) = setup::begin(store, id)
            {
                eprintln!("setup after a move: {}", e.message);
                let line = format!("The worktree was not made ready: {}", e.message);
                let _ = lock(store).note(id, line);
            }
            for id in &ids {
                refresh_all(store, id);
                all.extend(lock(store).checkout_threads(id).unwrap_or_default());
            }
            Ok(all.into_iter().map(|t| t.id).collect::<HashSet<_>>())
        });
        // What was sent to these threads meanwhile is queued: nothing else sends it.
        for id in queued.await? {
            self.send_queued(&id).await;
        }
        Ok(())
    }

    fn close_all_of(&self, threads: &[ThreadId]) {
        for t in threads {
            self.terminals.close(t);
            self.shared.close(t);
        }
    }
}

/// The threads that move with `id`, itself first: all of a worktree, but of the local checkout only
/// those below it. Then those that stay in the local checkout.
fn who(store: &Shared, ctx: &ThreadCtx) -> Result<(Vec<Thread>, Vec<Thread>), ProtoError> {
    let all = lock(store).threads()?;
    let (me, away) = (
        &ctx.thread,
        matches!(ctx.thread.workspace, Workspace::Worktree { .. }),
    );
    let mut moves = vec![me.clone()];
    let mut local = Vec::new();
    for t in &all {
        if t.id == me.id || t.project_id != me.project_id {
            continue;
        }
        let below = || crate::limits::upward(&all, t).any(|above| above.id == me.id);
        if t.workspace == me.workspace && (away || below()) {
            moves.push(t.clone());
        } else if t.workspace == Workspace::Main {
            local.push(t.clone());
        }
    }
    Ok((moves, local))
}

/// The local checkout, by one of the threads in it; by the one that comes if there is none.
fn local<'a>(store: &'a Shared, ctx: &ThreadCtx, there: &[Thread]) -> Result<Place<'a>> {
    let main = |t: &&Thread| t.parent_id.is_none() && !t.archived;
    let ctx = match there.iter().find(main).or(there.first()) {
        Some(t) => lock(store).ctx(&t.id).map_err(plain)?,
        None => {
            let mut ctx = ctx.clone();
            ctx.thread.workspace = Workspace::Main;
            ctx.cwd = ctx.project_path.clone();
            ctx
        }
    };
    Place::of(store, ctx)
}

fn ids(threads: &[Thread]) -> Vec<ThreadId> {
    threads.iter().map(|t| t.id.clone()).collect()
}

// ---- the question ----

fn preview(store: &Shared, id: &ThreadId) -> Result<(MovePreview, Vec<ThreadId>), ProtoError> {
    let ctx = lock(store).ctx(id)?;
    repo_cwd(&ctx)?;
    let (moves, there) = who(store, &ctx)?;
    let moves = ids(&moves);
    let look = || -> Result<MovePreview> {
        let here = Place::of(store, ctx.clone())?;
        let mut found = MovePreview {
            files: changed(&here, &moves)?,
            along: moves[1..].to_vec(),
            ..MovePreview::default()
        };
        match &ctx.thread.workspace {
            Workspace::Folder { .. } => bail!("this thread has a folder of its own already"),
            Workspace::Main => {
                let project = Path::new(&ctx.project_path);
                let prefix = lock(store).branch_prefix();
                found.branch = git::free_branch(project, &prefix, &ctx.thread.title);
                found.local = git::current_branch(&here.root);
                if !git::ok(&here.root, &["remote"])?.is_empty() {
                    found.commits = count(&here.root, &["HEAD", "--not", "--remotes"])?;
                }
                (found.copies, found.listed) = setup::to_copy(store, id).map_err(plain)?;
            }
            Workspace::Worktree { .. } => {
                let to = local(store, &ctx, &there)?;
                found.branch = git::current_branch(&here.root).unwrap_or_default();
                found.local = git::current_branch(&to.root);
                found.there = ids(&there);
                found.in_the_way = in_the_way(&to)?;
                let head =
                    commit_of(&here.root, "HEAD").context("there are no commits here yet")?;
                found.commits = count(&to.root, &[&head, "--not", "HEAD"])?;
                found.ignored = ignored(&here.root)?;
            }
        }
        Ok(found)
    };
    Ok((look().map_err(git_err)?, moves))
}

/// The changed files of the checkout, and whose they are.
fn changed(p: &Place<'_>, moves: &[ThreadId]) -> Result<Vec<MoveFile>> {
    let files = stash::changed(&p.root)?;
    let mut authors = p.authors(&files).unwrap_or_else(|e| {
        eprintln!("git: cannot tell whose files these are: {e:#}");
        Default::default()
    });
    let args = ["diff", "--numstat", "-z", "--no-renames", "HEAD"];
    let out = git::run_git(&p.root, &args, LOCAL)?;
    let lines = git::paths(&out.stdout);
    let counts: std::collections::HashMap<&str, (u32, u32)> = (lines.iter())
        .filter_map(|line| {
            let mut f = line.splitn(3, '\t');
            let (plus, minus, path) = (f.next()?, f.next()?, f.next()?);
            // A binary file has a dash.
            Some((path, (plus.parse().ok()?, minus.parse().ok()?)))
        })
        .collect();
    let found = files.into_iter().map(|file| {
        let by = authors.remove(&file.path).unwrap_or_default();
        let (additions, deletions) = match counts.get(file.path.as_str()) {
            Some(n) => *n,
            None => (lines_of(&p.root.join(&file.path)), 0),
        };
        let (mine, others): (Vec<_>, Vec<_>) = by.into_iter().partition(|t| moves.contains(t));
        MoveFile {
            file,
            additions,
            deletions,
            mine: !mine.is_empty(),
            others,
        }
    });
    Ok(found.collect())
}

/// The lines of a file that git does not know yet; 0 for one that is large or no text.
fn lines_of(path: &Path) -> u32 {
    let small =
        std::fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() <= MAX_COUNTED);
    let text = small.then(|| std::fs::read(path).ok()).flatten();
    let text = text.filter(|t| !t.contains(&0)).unwrap_or_default();
    let open = !text.is_empty() && !text.ends_with(b"\n");
    text.iter().filter(|b| **b == b'\n').count() as u32 + u32::from(open)
}

/// What git ignores there; a folder of which all is ignored counts once.
fn ignored(root: &Path) -> Result<Vec<String>> {
    let args = [
        "ls-files",
        "-z",
        "--others",
        "--ignored",
        "--exclude-standard",
        "--directory",
    ];
    let out = git::run_git(root, &args, LOCAL)?;
    let mut found = git::paths(&out.stdout);
    found.truncate(MAX_IGNORED);
    Ok(found)
}

/// All changed files of the local checkout, each with the last thread that changed it.
fn in_the_way(to: &Place<'_>) -> Result<Vec<bunshn_protocol::InTheWay>> {
    let files = stash::changed(&to.root)?;
    let mut authors = to.authors(&files).unwrap_or_default();
    let found = files.into_iter().map(|file| {
        let by = authors.remove(&file.path).unwrap_or_default();
        bunshn_protocol::InTheWay {
            thread: by.into_iter().next(),
            file,
        }
    });
    Ok(found.collect())
}

// ---- the move ----

/// Check all that can be checked, and hold the checkouts.
fn begin(store: &Shared, id: &ThreadId, to: &MoveTo, stash: bool) -> Result<Begun, ProtoError> {
    let ctx = lock(store).ctx(id)?;
    let cwd = repo_cwd(&ctx)?;
    let repo = git::common_dir(&cwd).ok_or_else(|| bad("no repository"))?;
    let turn = lock_merges(&repo);
    let _turn = lock(&turn);
    let back = !matches!(to, MoveTo::Worktree { .. });
    match (&ctx.thread.workspace, back) {
        (Workspace::Main, false) | (Workspace::Worktree { .. }, true) => {}
        (Workspace::Folder { .. }, _) => {
            return Err(bad("this thread has a folder of its own already"));
        }
        _ => return Err(bad("the thread is there already")),
    }
    let (moves, there) = who(store, &ctx)?;
    lock(store).hold_checkout(id)?;
    let mut held = vec![id.clone()];
    let checked = (|| {
        let from = Place::of(store, ctx.clone())?;
        quiet(&from)?;
        if !back {
            return Ok(None);
        }
        let to_place = local(store, &ctx, &there)?;
        if to_place.id() != id {
            lock(store).hold_checkout(to_place.id()).map_err(plain)?;
            held.push(to_place.id().clone());
        }
        quiet(&to_place)?;
        check_back(&from, &to_place, *to == MoveTo::Merge, stash)
    })();
    if !matches!(checked, Ok(None)) {
        let mut s = lock(store);
        held.iter().for_each(|id| s.release(id));
    }
    Ok(match checked.map_err(git_err)? {
        Some(outcome) => Begun::Out(outcome),
        None => Begun::Go(Held {
            threads: ids(&moves),
            held,
            leaves: back.then(|| ctx.cwd.clone()),
        }),
    })
}

/// No merge and no rebase is under way there, ours or git's.
fn quiet(p: &Place<'_>) -> Result<()> {
    lock(p.store).no_merge(p.id()).map_err(plain)?;
    if let Some(what) = git::busy(&p.root)? {
        bail!(
            "a {what} is under way in {}; finish or abort it first",
            p.root.display()
        );
    }
    Ok(())
}

/// What keeps the threads of the worktree `from` out of the local checkout `to`, before anything
/// is touched.
fn check_back(
    from: &Place<'_>,
    to: &Place<'_>,
    merges: bool,
    stash: bool,
) -> Result<Option<SyncOutcome>> {
    if git::common_dir(&from.root) != git::common_dir(&to.root) {
        bail!("this worktree belongs to another repository");
    }
    let branch = git::current_branch(&from.root)
        .context("the worktree is on no branch; check one out there first")?;
    let head = commit_of(&from.root, "HEAD").context("there are no commits here yet")?;
    if !stash {
        let files = in_the_way(to)?;
        if !files.is_empty() {
            return Ok(Some(SyncOutcome::Blocked(files)));
        }
    }
    // Files that git does not know in the worktree, and ignores there.
    let new = stash::changed(&from.root)?.into_iter().map(|f| f.path);
    refuse_ignored_of(&to.root, &new.collect::<BTreeSet<_>>())?;
    if !merges {
        return Ok(None);
    }
    let into = git::current_branch(&to.root)
        .context("the local checkout is on no branch; check one out there first")?;
    let conflicts = merge::look(&to.root, &head)?;
    if conflicts.is_empty() {
        return Ok(None);
    }
    // They are solved in the worktree: its branch gets what the local one has.
    let full = format!("refs/heads/{into}");
    let tip = commit_of(&to.root, "HEAD").context("there are no commits yet")?;
    let found = merge::look(&from.root, &tip)?;
    let names = conflicts.iter().map(|f| f.path.clone()).collect();
    if found.is_empty() {
        bail!("{branch} and {into} conflict");
    }
    merge::found(
        from.store,
        &from.ctx,
        &from.root,
        MergeOf::Base,
        &full,
        found,
        None,
    )
    .map_err(plain)?;
    Ok(Some(SyncOutcome::Conflicts(names)))
}

fn work(
    store: &Shared,
    id: &ThreadId,
    threads: &[ThreadId],
    to: &MoveTo,
    stash: bool,
    step: Step<'_>,
) -> Result<SyncOutcome, ProtoError> {
    let ctx = lock(store).ctx(id)?;
    let repo = git::common_dir(Path::new(&ctx.cwd)).ok_or_else(|| bad("no repository"))?;
    let turn = lock_merges(&repo);
    let _turn = lock(&turn);
    let done = || match to {
        MoveTo::Worktree { branch, files } => {
            let only = files.iter().cloned().collect();
            to_worktree(
                &Place::of(store, ctx.clone())?,
                threads,
                branch,
                &only,
                step,
            )
            .map(|()| SyncOutcome::Done)
        }
        _ => {
            let (_, there) = who(store, &ctx).map_err(plain)?;
            let to_place = local(store, &ctx, &there)?;
            let from = Place::of(store, ctx.clone())?;
            back(&from, &to_place, threads, *to == MoveTo::Merge, stash, step)
        }
    };
    done().map_err(git_err)
}

fn to_worktree(
    p: &Place<'_>,
    threads: &[ThreadId],
    branch: &str,
    only: &BTreeSet<String>,
    step: Step<'_>,
) -> Result<()> {
    let here = git::current_branch(&p.root).context("check out a branch first")?;
    let tip = commit_of(&p.root, "HEAD").context("there are no commits here yet")?;
    let project = PathBuf::from(&p.ctx.project_path);
    let root = {
        let name = project
            .file_name()
            .map(|n| n.to_string_lossy().into_owned());
        let s = lock(p.store);
        s.worktree_root()
            .join(git::slugify(&name.unwrap_or_default()))
    };
    let stash = p.copy_away(Some(&here), Some(only))?;
    let mut m = Moving {
        id: uuid::Uuid::now_v7().to_string(),
        threads: threads.to_vec(),
        project: p.ctx.project_path.clone(),
        path: String::new(),
        branch: branch.to_owned(),
        tip: tip.clone(),
        kind: Kind::Making,
        stash: stash.clone(),
    };
    let made = step("copied").and_then(|()| {
        git::add_worktree_on(&project, &root, branch, &tip, |path| {
            m.path = path.to_string_lossy().into_owned();
            lock(p.store).put_moving(&m, Some(&m)).map_err(plain)?;
            step("making")
        })
    });
    let path = match made {
        Ok(path) => path,
        Err(e) => {
            let _ = lock(p.store).put_moving(&m, None);
            if let Some(s) = &stash {
                drop_stash(p.store, s).map_err(plain)?;
            }
            return Err(e);
        }
    };
    m.kind = Kind::There;
    let mut cleared = false;
    let done = (|| {
        lock(p.store).put_moving(&m, Some(&m)).map_err(plain)?;
        step("made")?;
        if let Some(s) = &stash {
            if let Back::Conflicts(files) = p.vault.restore(&s.id, &path, || Ok(()))? {
                bail!("{} cannot be written there", files.join(", "));
            }
            if !p.vault.is_in(&s.id, &path)? {
                bail!("the files in the new worktree are not the same");
            }
            step("filled")?;
            if commit_of(&p.root, "HEAD").as_ref() != Some(&tip) {
                bail!("somebody made a commit meanwhile; try again");
            }
            // It puts them back itself if it fails.
            p.clear_away(s)?;
            cleared = true;
        }
        step("cleared")?;
        let stay = stash::changed(&p.root).map_or(0, |f| f.len() as u32);
        let stays = match stay {
            0 => String::new(),
            n => format!(
                " {} that belong to others stayed in the old folder.",
                files(n)
            ),
        };
        let arrived = Arrived {
            worktree: Some(&m.path),
            branch,
            base: Some(&here),
            merged: None,
            stash: stash.as_ref().map(|s| s.id.as_str()),
            leaves: None,
            line: "Moved to its own worktree".to_owned(),
            agents: format!(
                "Note: the user moved this thread to a worktree of its own. It now works in {}, \
                 on the new branch {branch} from {here}.{stays}",
                m.path
            ),
        };
        lock(p.store).arrived(&m, &arrived).map_err(plain)
    })();
    if let Err(e) = done {
        // The files first: once they are back, what is in the worktree is a copy.
        // Its own statement: the lock must be free again when the files are put back.
        let open = lock(p.store).unfinished_stashes().unwrap_or_default();
        let undone = match &stash {
            Some(s) if cleared => p.undo(s),
            Some(s) if open.iter().any(|(a, _)| a.id == s.id) => {
                drop_stash(p.store, s).map_err(plain)
            }
            _ => Ok(()),
        };
        // This made the worktree and its branch a moment ago, and nobody works there yet. A
        // branch that has a commit all the same stays.
        let as_made = git::still_at(&project, branch, &tip);
        if let Err(e) =
            git::remove_worktree_within(git::REMOVE_BRIEF, &project, &path, branch, as_made, true)
        {
            eprintln!("move: {} is left behind: {e:#}", path.display());
        }
        let _ = lock(p.store).put_moving(&m, None);
        undone?;
        return Err(e.context("nothing was moved"));
    }
    if let Some(s) = &stash
        && let Err(e) = p.vault.forget(&s.id)
    {
        eprintln!("stash: files left behind: {e:#}");
    }
    Ok(())
}

fn back(
    from: &Place<'_>,
    to: &Place<'_>,
    threads: &[ThreadId],
    merges: bool,
    stash: bool,
    step: Step<'_>,
) -> Result<SyncOutcome> {
    let branch = git::current_branch(&from.root).context("the worktree is on no branch")?;
    let tip = commit_of(&from.root, "HEAD").context("there are no commits here yet")?;
    let mut m = Moving {
        id: uuid::Uuid::now_v7().to_string(),
        threads: threads.to_vec(),
        project: from.ctx.project_path.clone(),
        path: from.ctx.cwd.clone(),
        branch: branch.clone(),
        tip,
        kind: if merges { Kind::Merge } else { Kind::Switch },
        stash: None,
    };
    // A branch without commits of its own is in there from the start.
    let was = landed(&m, &to.root);
    m.stash = from.copy_away(Some(&branch), None)?;
    let went = (|| {
        lock(from.store).put_moving(&m, Some(&m)).map_err(plain)?;
        step("copied")?;
        if let Some(s) = &m.stash
            && let Err(e) = from.clear_away(s)
        {
            // Its files are back already.
            m.stash = None;
            return Err(e);
        }
        step("put away")?;
        if merges {
            let full = format!("refs/heads/{branch}");
            return to.bring_in(MergeOf::Base, &full, Some(UpdateMethod::Merge), stash);
        }
        // Git has a branch checked out in one place only.
        git::ok(&from.root, &["switch", "-q", "--detach"])?;
        step("detached")?;
        to.switch(SwitchTo::Local(branch.clone()), stash)
    })();
    if !landed(&m, &to.root) || (was && !matches!(went, Ok(SyncOutcome::Done))) {
        let undone = put_back(from.store, &m);
        let _ = lock(from.store).put_moving(&m, None);
        undone?;
        return match went {
            Ok(SyncOutcome::Done) => bail!("the local checkout did not follow; nothing was moved"),
            Ok(other) => Ok(other),
            Err(e) => Err(e.context("nothing was moved")),
        };
    }
    if let Err(e) = went {
        eprintln!("move: {e:#}");
    }
    let done = step("landed").and_then(|()| finish(from.store, &m, step));
    if let Err(e) = done {
        // Not hidden until then.
        if let Some(s) = &m.stash {
            let _ = lock(from.store).set_stash(&s.id, StashState::Kept, &[]);
        }
        return Err(e.context("it is finished when Bunshn starts again"));
    }
    Ok(SyncOutcome::Done)
}

/// Whether the branch is in the local checkout.
fn landed(m: &Moving, root: &Path) -> bool {
    match m.kind {
        Kind::Making | Kind::There => false,
        Kind::Merge => contains(root, "HEAD", &m.tip).unwrap_or(false),
        Kind::Switch | Kind::Leaving => {
            git::current_branch(root).as_deref() == Some(m.branch.as_str())
        }
    }
}

/// The way back failed before the branch landed: the worktree gets its branch and its files again.
fn put_back(store: &Shared, m: &Moving) -> Result<()> {
    let root = Path::new(&m.path);
    if git::current_branch(root).is_none() {
        let args = ["switch", "-q", "--no-guess", &m.branch];
        let out = git::run_git(root, &args, WORKTREE_ADD)?;
        if !out.ok {
            eprintln!("move: git switch: {}", out.stderr.trim());
        }
    }
    let Some(s) = &m.stash else { return Ok(()) };
    let ctx = lock(store).ctx(&s.thread_id).map_err(plain)?;
    Place::of(store, ctx)?.undo(s)
}

/// The branch is in the local checkout: its uncommitted changes follow, and the threads.
fn finish(store: &Shared, m: &Moving, step: Step<'_>) -> Result<()> {
    let root = stash::top(Path::new(&m.project))?;
    let on = git::current_branch(&root).unwrap_or_else(|| m.branch.clone());
    let mut left = String::new();
    let mut whole = None;
    if let Some(s) = &m.stash {
        lock(store).rehome_stash(&s.id, &on).map_err(plain)?;
        step("rehomed")?;
        let vault = vault(store, &s.project_id.0);
        let kept = match vault.restore(&s.id, &root, || Ok(())) {
            Ok(Back::Done) => {
                whole = Some(s.id.as_str());
                None
            }
            Ok(Back::Conflicts(files)) => Some((files, "they conflict with what is there")),
            Err(e) => {
                eprintln!("move: {e:#}");
                Some((Vec::new(), "they could not be written"))
            }
        };
        if let Some((names, why)) = kept {
            let keep = lock(store).set_stash(&s.id, StashState::Kept, &names);
            keep.map_err(plain)?;
            left = format!(". {} are in a stash, as {why}", files(s.files));
        }
        step("restored")?;
    }
    let now = commit_of(&root, "HEAD").unwrap_or_default();
    let merges = m.kind == Kind::Merge;
    let how = match merges {
        true => format!("{} was merged into {on}", m.branch),
        false => format!("It is on {on} now"),
    };
    let arrived = Arrived {
        worktree: None,
        branch: &on,
        base: None,
        merged: merges.then_some((&m.tip, &now)),
        stash: whole,
        leaves: Some(Moving {
            kind: Kind::Leaving,
            stash: None,
            ..m.clone()
        }),
        line: format!("Moved back to the local checkout. {how}{left}"),
        agents: format!(
            "Note: the user moved this thread back to the project's own folder. It now works in \
             {}, on the branch {on}. {how}{left}. The old folder is gone.",
            m.project
        ),
    };
    lock(store).arrived(m, &arrived).map_err(plain)?;
    if let (Some(id), Some(s)) = (whole, &m.stash)
        && let Err(e) = vault(store, &s.project_id.0).forget(id)
    {
        eprintln!("stash: files left behind: {e:#}");
    }
    Ok(())
}

/// Remove the worktree that `id` has left, if all sessions `followed`; else the next server start
/// does it.
fn leave(store: &Shared, id: &ThreadId, followed: bool) {
    let all = lock(store).moving().unwrap_or_default();
    let mine = |m: &&Moving| m.kind == Kind::Leaving && m.threads.first() == Some(id);
    for m in all.iter().filter(mine) {
        let gone = match followed {
            true => remove(store, m),
            false => Err(anyhow::anyhow!("the agent has not left it yet")),
        };
        if let Err(e) = gone {
            eprintln!("move: {e:#}");
            let line = format!(
                "The old worktree is still at {}. Bunshn removes it when it starts again",
                m.path
            );
            let _ = lock(store).note(id, line);
        }
    }
    merge::sweep(store);
}

/// Commits that were made in the worktree on no branch, since it gave its own to the local
/// checkout, get one: only its reflog knows them, and that goes with it.
fn save_commits(store: &Shared, m: &Moving) -> Result<()> {
    let root = Path::new(&m.path);
    // What is left of a removal that stopped half way has no `.git`, and no HEAD of its own.
    if !root.join(".git").exists() || git::current_branch(root).is_some() {
        return Ok(());
    }
    let Some(head) = commit_of(root, "HEAD") else {
        return Ok(());
    };
    let loose = [&head, "--not", "--branches", "--tags", "--remotes"];
    if count(root, &loose)? == 0 {
        return Ok(());
    }
    let mut names = (1..100).map(|n| match n {
        1 => format!("{}-left", m.branch),
        n => format!("{}-left-{n}", m.branch),
    });
    let name = names.find(|n| !git::has_branch(root, n));
    let name = name.context("no name is free for the commits left there")?;
    git::ok(root, &["branch", "--no-track", &name, &head])?;
    if let Some(id) = m.threads.first() {
        let line = format!("Commits made in the old worktree since are on {name}");
        lock(store).note(id, line).map_err(plain)?;
    }
    Ok(())
}

/// Without force: git keeps a worktree that has changes. The branch stays.
fn remove(store: &Shared, m: &Moving) -> Result<()> {
    let used =
        |t: &Thread| matches!(&t.workspace, Workspace::Worktree { path, .. } if *path == m.path);
    if !lock(store).threads().map_err(plain)?.iter().any(used) {
        let (project, path) = (Path::new(&m.project), Path::new(&m.path));
        save_commits(store, m)?;
        git::remove_worktree_within(git::REMOVE_BRIEF, project, path, &m.branch, false, false)?;
    }
    lock(store).put_moving(m, None).map_err(plain)
}

// ---- after a restart ----

/// Undo or finish what the last server was stopped in the middle of. Before `branches::recover`,
/// which then brings the files back to where this says they belong.
pub fn recover(store: &Shared) {
    // Its own statement: in the head of the loop the lock would be held all through it.
    let all = lock(store).moving().unwrap_or_default();
    for m in all {
        let done = match m.kind {
            Kind::Leaving => remove(store, &m),
            Kind::Making => clear_up(store, &m),
            Kind::There => unmake(store, &m),
            Kind::Switch | Kind::Merge => go_on(store, &m),
        };
        if let Err(e) = done {
            eprintln!("move: {e:#}");
        }
    }
}

/// Git was stopped while it made a worktree. The files that went there are still where they were.
fn clear_up(store: &Shared, m: &Moving) -> Result<()> {
    lock(store).put_moving(m, None).map_err(plain)?;
    let (project, path) = (Path::new(&m.project), Path::new(&m.path));
    if path.exists() && !git::holds_only(project, path, &m.tip)? {
        bail!("{} was changed since, and stays", m.path);
    }
    // One that is being made is locked.
    let _ = git::run_git(project, &["worktree", "unlock", &m.path], LOCAL);
    let as_made = git::still_at(project, &m.branch, &m.tip);
    git::remove_worktree_within(git::REMOVE_BRIEF, project, path, &m.branch, as_made, true)
        .map(drop)
}

/// Take a worktree away that no thread got to. What is in it are copies; should somebody have
/// worked there since, it stays.
fn unmake(store: &Shared, m: &Moving) -> Result<()> {
    lock(store).put_moving(m, None).map_err(plain)?;
    let (project, path) = (Path::new(&m.project), Path::new(&m.path));
    if let Some(s) = &m.stash {
        let vault = vault(store, &s.project_id.0);
        vault.restore(&s.id, path, || Ok(()))?;
        if !vault.clear(&s.id, path)? {
            bail!("{} was changed since, and stays", m.path);
        }
    }
    git::remove_worktree_within(git::REMOVE_BRIEF, project, path, &m.branch, true, false).map(drop)
}

fn go_on(store: &Shared, m: &Moving) -> Result<()> {
    let root = stash::top(Path::new(&m.project))?;
    if landed(m, &root) {
        finish(store, m, &|_| Ok(()))?;
        // No agent runs yet that could be in there.
        return remove(store, m);
    }
    lock(store).put_moving(m, None).map_err(plain)?;
    // The files themselves come back with the other stashes.
    put_back(
        store,
        &Moving {
            stash: None,
            ..m.clone()
        },
    )
}

#[cfg(test)]
mod tests {
    use std::{collections::BTreeMap, panic::AssertUnwindSafe};

    use bunshn_protocol::Request;

    use super::*;
    use crate::temp::{copy_repo, temp_dir, template};

    struct Rig {
        store: Shared,
        id: ThreadId,
        repo: PathBuf,
    }

    fn git_in(dir: &Path, args: &[&str]) -> String {
        git::ok(dir, args).unwrap()
    }

    fn build_open_changes(repo: &Path) {
        let run = |args: &[&str]| git_in(repo, args);
        run(&["init", "-q", "-b", "main"]);
        run(&["config", "user.name", "T"]);
        run(&["config", "user.email", "t@localhost"]);
        for f in ["a.txt", "gone.txt", "staged.txt"] {
            std::fs::write(repo.join(f), "one\ntwo\n").unwrap();
        }
        std::fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        run(&["add", "."]);
        run(&["commit", "-q", "-m", "x"]);
        std::fs::write(repo.join("a.txt"), "one\r\nmine\n").unwrap();
        std::fs::write(repo.join("staged.txt"), "staged\n").unwrap();
        run(&["add", "staged.txt"]);
        std::fs::remove_file(repo.join("gone.txt")).unwrap();
        std::fs::create_dir(repo.join("new")).unwrap();
        std::fs::write(repo.join("new/b.bin"), [0, 1, 13, 10]).unwrap();
        std::fs::write(repo.join("notes.txt"), "of somebody else").unwrap();
    }

    /// A project on main with every kind of open change, and `notes.txt`, which nobody ticks.
    fn rig() -> Rig {
        let repo = temp_dir("move-repo");
        copy_repo(&template("move", build_open_changes), &repo);

        let mut store = Store::open(&temp_dir("move-data").join("t.db")).unwrap();
        let path = repo.to_string_lossy().into_owned();
        let Response::Project(p) = store.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let new = Request::CreateThread {
            project_id: p.id,
            title: "Retry budget".into(),
            provider: bunshn_protocol::Provider::ClaudeCode,
            model: None,
            permission_mode: Default::default(),
        };
        let Response::Thread(t) = store.handle(new).unwrap() else {
            panic!("thread")
        };
        Rig {
            store: Arc::new(Mutex::new(store)),
            id: t.id,
            repo,
        }
    }

    /// Every file but git's own, and what git says of them.
    fn exactly(dir: &Path) -> (BTreeMap<String, Vec<u8>>, String) {
        let args = ["ls-files", "-z", "--cached", "--others"];
        let out = git::run_git(dir, &args, LOCAL).unwrap();
        let all = git::paths(&out.stdout).into_iter();
        let files = all.filter_map(|f| Some((f.clone(), std::fs::read(dir.join(&f)).ok()?)));
        let args = ["status", "--porcelain=v2", "-b", "--untracked-files=all"];
        (files.collect(), git_in(dir, &args))
    }

    impl Rig {
        fn there(&self) -> MoveTo {
            let files = ["a.txt", "gone.txt", "staged.txt", "new/b.bin"];
            MoveTo::Worktree {
                branch: "bunshn/retry".into(),
                files: files.map(str::to_owned).to_vec(),
            }
        }

        fn go(&self, to: &MoveTo, stash: bool, step: Step<'_>) -> Result<SyncOutcome, String> {
            let begun = begin(&self.store, &self.id, to, stash).map_err(|e| e.message)?;
            let held = match begun {
                Begun::Out(outcome) => return Ok(outcome),
                Begun::Go(held) => held,
            };
            let done = std::panic::catch_unwind(AssertUnwindSafe(|| {
                work(&self.store, &self.id, &held.threads, to, stash, step)
            }));
            let mut s = lock(&self.store);
            held.held.iter().for_each(|id| s.release(id));
            done.map_err(|_| "cut off".to_owned())?
                .map_err(|e| e.message)
        }

        fn thread(&self) -> Thread {
            lock(&self.store).ctx(&self.id).unwrap().thread
        }

        fn worktrees(&self) -> usize {
            git_in(&self.repo, &["worktree", "list"]).lines().count()
        }

        fn restart(&self) {
            merge::recover(&self.store);
            recover(&self.store);
            crate::branches::recover(&self.store);
        }

        fn nothing_left(&self) {
            let s = lock(&self.store);
            assert_eq!(s.moving().unwrap(), []);
            assert_eq!(s.unfinished_stashes().unwrap(), []);
            assert_eq!(s.stashes(&self.thread_project(&s)).unwrap(), []);
        }

        fn thread_project(&self, s: &Store) -> bunshn_protocol::ProjectId {
            s.ctx(&self.id).unwrap().thread.project_id
        }
    }

    /// Stop it at `at`: with an error, or as if the server was killed there.
    fn stop(at: &str, kill: bool) -> impl Fn(&str) -> Result<()> {
        let at = at.to_owned();
        move |step| match (step == at, kill) {
            (false, _) => Ok(()),
            (true, true) => panic!("killed at {step}"),
            (true, false) => bail!("stopped at {step}"),
        }
    }

    #[test]
    fn a_move_that_stops_anywhere_changes_nothing() {
        let r = rig();
        let before = exactly(&r.repo);
        for kill in [false, true] {
            for at in ["copied", "making", "made", "filled", "cleared"] {
                let e = r.go(&r.there(), false, &stop(at, kill)).unwrap_err();
                r.restart();
                assert_eq!(exactly(&r.repo), before, "{at} {kill}: {e}");
                assert_eq!(r.worktrees(), 1, "{at} {kill}");
                assert!(!git::has_branch(&r.repo, "bunshn/retry"), "{at} {kill}");
                assert_eq!(r.thread().workspace, Workspace::Main);
                r.nothing_left();
            }
        }
        assert_eq!(r.go(&r.there(), false, &|_| Ok(())), Ok(SyncOutcome::Done));
        r.nothing_left();
        let Workspace::Worktree { path, branch } = r.thread().workspace else {
            panic!("not moved")
        };
        assert_eq!(branch, "bunshn/retry");
        let there = exactly(Path::new(&path)).0;
        for f in ["a.txt", "staged.txt", "new/b.bin"] {
            assert_eq!(there.get(f), before.0.get(f), "{f}");
        }
        assert!(!there.contains_key("notes.txt") && !there.contains_key("gone.txt"));
        let staged = ["diff", "--cached", "--name-only"];
        assert_eq!(git_in(Path::new(&path), &staged), "staged.txt");
        assert_eq!(git_in(&r.repo, &["status", "--porcelain"]), "?? notes.txt");
    }

    /// The server was killed while git made the worktree.
    #[test]
    fn a_half_made_worktree_goes_unless_somebody_worked_there() {
        let r = rig();
        let before = exactly(&r.repo);
        for worked in [false, true] {
            let go = r.go(&r.there(), false, &stop("making", true));
            assert_eq!(go, Err("cut off".into()));
            let m = lock(&r.store).moving().unwrap().remove(0);
            // As git leaves it: registered, locked, and with some of the files.
            std::fs::remove_dir(&m.path).unwrap();
            let add = ["worktree", "add", "-q", "--lock", "-b", &m.branch, &m.path];
            git_in(&r.repo, &add);
            std::fs::remove_file(Path::new(&m.path).join("a.txt")).unwrap();
            let new = Path::new(&m.path).join("new.txt");
            if worked {
                std::fs::write(&new, "work").unwrap();
            }
            r.restart();
            r.nothing_left();
            assert_eq!(exactly(&r.repo), before);
            assert_eq!(new.exists(), worked);
            assert_eq!(r.worktrees(), 1 + usize::from(worked));
            assert_eq!(git::has_branch(&r.repo, &m.branch), worked);
        }
    }

    /// Somebody committed in the old worktree, which is on no branch any more, before it went.
    #[test]
    fn commits_left_in_the_old_worktree_get_a_branch() {
        for restart in [false, true] {
            let r = rig();
            r.go(&r.there(), false, &|_| Ok(())).unwrap();
            let Workspace::Worktree { path, .. } = r.thread().workspace else {
                panic!("not moved")
            };
            std::fs::remove_file(r.repo.join("notes.txt")).unwrap();
            r.go(&MoveTo::Switch, false, &|_| Ok(())).unwrap();
            let wt = Path::new(&path);
            std::fs::write(wt.join("late.txt"), "late").unwrap();
            git_in(wt, &["add", "late.txt"]);
            git_in(wt, &["commit", "-q", "-m", "late"]);
            let late = git_in(wt, &["rev-parse", "HEAD"]);
            match restart {
                true => r.restart(),
                false => leave(&r.store, &r.id, true),
            }
            assert!(!wt.exists());
            assert_eq!(git_in(&r.repo, &["rev-parse", "bunshn/retry-left"]), late);
            r.nothing_left();
        }
    }

    /// The question names all that goes with the worktree.
    #[test]
    fn all_ignored_files_are_listed() {
        let r = rig();
        r.go(&r.there(), false, &|_| Ok(())).unwrap();
        let Workspace::Worktree { path, .. } = r.thread().workspace else {
            panic!("not moved")
        };
        for n in 0..60 {
            std::fs::write(Path::new(&path).join(format!("{n}.log")), "x").unwrap();
        }
        let (found, _) = preview(&r.store, &r.id).unwrap();
        assert_eq!(found.ignored.len(), 60);
    }

    /// Undone, or finished if the files had landed.
    fn a_way_back_that_stops(merges: bool, kill: bool, at: &str) {
        let r = rig();
        r.go(&r.there(), false, &|_| Ok(())).unwrap();
        let Workspace::Worktree { path, .. } = r.thread().workspace else {
            panic!("not moved")
        };
        let wt = PathBuf::from(&path);
        std::fs::write(wt.join("done.txt"), "done").unwrap();
        git_in(&wt, &["add", "done.txt"]);
        git_in(&wt, &["commit", "-q", "-m", "done", "--", "done.txt"]);
        std::fs::remove_file(r.repo.join("notes.txt")).unwrap();
        let (there, local) = (exactly(&wt), exactly(&r.repo));

        let to = if merges {
            MoveTo::Merge
        } else {
            MoveTo::Switch
        };
        let e = r.go(&to, false, &stop(at, kill)).unwrap_err();
        let what = format!("{at}, merges {merges}, killed {kill}: {e}");
        r.restart();
        r.nothing_left();
        if ["copied", "put away", "detached"].contains(&at) {
            assert_eq!((exactly(&wt), exactly(&r.repo)), (there, local), "{what}");
            assert_ne!(r.thread().workspace, Workspace::Main, "{what}");
            return;
        }
        assert_eq!(r.thread().workspace, Workspace::Main, "{what}");
        // Git writes a file without changes with the line endings of this computer.
        let but_ignore = |mut files: BTreeMap<String, Vec<u8>>| {
            files.remove(".gitignore");
            files
        };
        let now = but_ignore(exactly(&r.repo).0);
        assert_eq!(now, but_ignore(there.0), "{what}");
        let on = if merges { "main" } else { "bunshn/retry" };
        assert_eq!(git::current_branch(&r.repo).as_deref(), Some(on));
        assert!(git::has_branch(&r.repo, "bunshn/retry"), "{what}");
    }

    /// A test for each case, as each takes long on Windows: so they run side by side.
    macro_rules! ways_back_that_stop {
        ($($name:ident: $merges:literal, $kill:literal, $at:literal;)*) => {$(
            #[test]
            fn $name() {
                a_way_back_that_stops($merges, $kill, $at);
            }
        )*};
    }

    // A merge does not detach.
    ways_back_that_stop! {
        a_switch_back_fails_at_copied: false, false, "copied";
        a_switch_back_fails_at_put_away: false, false, "put away";
        a_switch_back_fails_at_detached: false, false, "detached";
        a_switch_back_fails_at_landed: false, false, "landed";
        a_switch_back_fails_at_rehomed: false, false, "rehomed";
        a_switch_back_fails_at_restored: false, false, "restored";
        a_switch_back_is_killed_at_copied: false, true, "copied";
        a_switch_back_is_killed_at_put_away: false, true, "put away";
        a_switch_back_is_killed_at_detached: false, true, "detached";
        a_switch_back_is_killed_at_landed: false, true, "landed";
        a_switch_back_is_killed_at_rehomed: false, true, "rehomed";
        a_switch_back_is_killed_at_restored: false, true, "restored";
        a_merge_back_fails_at_copied: true, false, "copied";
        a_merge_back_fails_at_put_away: true, false, "put away";
        a_merge_back_fails_at_landed: true, false, "landed";
        a_merge_back_fails_at_rehomed: true, false, "rehomed";
        a_merge_back_fails_at_restored: true, false, "restored";
        a_merge_back_is_killed_at_copied: true, true, "copied";
        a_merge_back_is_killed_at_put_away: true, true, "put away";
        a_merge_back_is_killed_at_landed: true, true, "landed";
        a_merge_back_is_killed_at_rehomed: true, true, "rehomed";
        a_merge_back_is_killed_at_restored: true, true, "restored";
    }
}
