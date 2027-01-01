//! Getting a new worktree ready. First the files that git ignores and the project wants in every
//! worktree are copied, then the marked actions run, one after the other: those of the
//! repository's file, if the user trusts it (`repo_actions.rs`), before the user's own.
//! The thread's first message waits in its queue (`Store::pop_prompt`) until all is done, or
//! until the user says "Start anyway". What fails keeps it waiting: the user decides.
//!
//! Kept in the store: after a restart the setup goes on with the step that was cut off, and the
//! message goes once.

use std::{
    collections::HashSet,
    fs,
    io::{self, Read as _, Write as _},
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use bunshn_client::words::hides;
use bunshn_protocol::{
    Event, MAX_COPY_PATTERN, MAX_COPY_PATTERNS, Project, ProjectSetup, ProtoError, SetupState,
    SetupStep, SetupWork, StepState, ThreadId, Workspace,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use crate::{
    Core, actions, git,
    repo_actions::{self, Reading},
    store::{SeqEvent, Store, append, bad, internal, lock, now_ms},
};

pub const SCHEMA: &str =
    "CREATE TABLE IF NOT EXISTS setups(thread_id TEXT PRIMARY KEY, json TEXT NOT NULL);";

/// The repository's own list of what to copy, as other tools read it too: lines like those of a
/// `.gitignore`.
const INCLUDE: &str = ".worktreeinclude";
/// The most files that are copied, and the names of how many are kept.
const FILES_MAX: usize = 10_000;
const NAMES_MAX: usize = 3;
/// The most bytes that are copied in all. Settings, keys and a small database fit; a folder of
/// build output or packages does not, and is made again faster than copied.
const BYTES_MAX: u64 = 500_000_000;
/// How much is copied before it is asked again whether to go on.
const PIECE: u64 = 1 << 20;
const STOPPED: &str = "stopped";
/// To look through a large folder of build output takes a while.
const LOOK: Duration = Duration::from_secs(120);

/// The list as it is kept, or why it cannot be.
pub fn checked(setup: ProjectSetup) -> Result<ProjectSetup, String> {
    let mut copy: Vec<String> = Vec::new();
    for p in setup.copy {
        let p = p.trim().to_owned();
        if p.is_empty() || p.starts_with('#') || p.chars().any(|c| hides(c) || c.is_control()) {
            return Err("give a file, a folder or a pattern such as .env*".into());
        }
        if p.chars().count() > MAX_COPY_PATTERN {
            return Err(format!("at most {MAX_COPY_PATTERN} characters: {p}"));
        }
        if !copy.contains(&p) {
            copy.push(p);
        }
    }
    if copy.len() > MAX_COPY_PATTERNS {
        return Err(format!("at most {MAX_COPY_PATTERNS} entries"));
    }
    Ok(ProjectSetup { copy })
}

/// What a new worktree of the project needs now.
/// `reading` is the repository's own file, in the worktree. Whether it is trusted shows when its
/// turn comes.
fn steps(p: &Project, reading: Option<&Reading>) -> Vec<SetupStep> {
    let own = !p.setup.copy.is_empty();
    let copy = |folder| own || actions::read(Path::new(folder), INCLUDE).is_some();
    let copy = p.folder().is_some_and(copy);
    let copy = copy.then(|| SetupWork::Copy {
        files: Vec::new(),
        count: 0,
    });
    let marked = p.actions.iter().filter(|a| a.new_worktree);
    let marked = marked.map(|a| SetupWork::Action {
        name: a.name.clone(),
        run: a.run.clone(),
    });
    let theirs = reading.map_or(&[][..], |r| r.actions());
    let theirs = repo_actions::unreplaced(&p.actions, theirs).filter(|a| a.new_worktree);
    let theirs = theirs.map(|a| SetupWork::Shared {
        name: a.name.clone(),
        run: a.run.clone(),
    });
    let step = |work| SetupStep {
        work,
        state: StepState::Waits,
        run: None,
    };
    copy.into_iter()
        .chain(theirs)
        .chain(marked)
        .map(step)
        .collect()
}

fn project_of(store: &Store, id: &ThreadId) -> Result<Project, ProtoError> {
    let project = store.ctx(id)?.thread.project_id;
    let mut projects = store.projects()?.into_iter();
    projects
        .find(|p| p.id == project)
        .ok_or_else(|| bad("no such project"))
}

/// What the thread's worktree needs now.
fn steps_of(store: &Arc<Mutex<Store>>, id: &ThreadId) -> Result<Vec<SetupStep>, ProtoError> {
    let found = repo_actions::of(store, id)?;
    let project = project_of(&lock(store), id)?;
    Ok(steps(&project, found.as_ref().map(|(_, _, r)| r)))
}

/// The thread has just got its worktree: get it ready, if there is anything to do.
pub fn begin(store: &Arc<Mutex<Store>>, id: &ThreadId) -> Result<(), ProtoError> {
    let steps = steps_of(store, id)?;
    if steps.is_empty() {
        return Ok(());
    }
    lock(store).put_setup(SetupState {
        thread_id: id.clone(),
        steps,
        started_at: now_ms(),
        ended_at: None,
        waits: true,
    })
}

/// The files that a new worktree of the thread's project gets a copy of, and whether the
/// repository's own list names them. None if they cannot be told: the setup then says why.
pub fn to_copy(
    store: &Arc<Mutex<Store>>,
    id: &ThreadId,
) -> Result<(Vec<String>, bool), ProtoError> {
    let project = project_of(&lock(store), id)?;
    let Some(folder) = project.folder().map(Path::new) else {
        return Ok((Vec::new(), false));
    };
    let listed = actions::read(folder, INCLUDE).is_some();
    let mut files = chosen(folder, &project.setup.copy).unwrap_or_default();
    files.retain(|f| fs::symlink_metadata(folder.join(f)).is_ok_and(|m| m.is_file()));
    Ok((files, listed))
}

/// `Request::RetrySetup`: what is done stays done; the rest is as the project has it now.
pub fn retry(store: &Arc<Mutex<Store>>, id: &ThreadId) -> Result<(), ProtoError> {
    // The worktree may be about to go.
    {
        let s = lock(store);
        let beside = s.checkout_threads(id)?.into_iter();
        s.none_held(&beside.map(|t| (t.id, String::new())).collect::<Vec<_>>())?;
    }
    let mut steps = steps_of(store, id)?;
    let mut st = lock(store);
    let old = st.setup(id).filter(|s| s.ended_at.is_some() && !s.ok());
    let old = old.ok_or_else(|| bad("there is nothing to run again"))?;
    let same = |a: &SetupWork, b: &SetupWork| match (a, b) {
        (SetupWork::Copy { .. }, SetupWork::Copy { .. }) => true,
        _ => a == b,
    };
    for step in &mut steps {
        let done = old.steps.iter().filter(|o| o.state == StepState::Done);
        if let Some(done) = done.into_iter().find(|o| same(&o.work, &step.work)) {
            *step = done.clone();
        }
    }
    st.put_setup(SetupState {
        steps,
        started_at: now_ms().max(old.started_at + 1),
        ended_at: None,
        ..old
    })
}

/// The thread's worktree is about to go: end its setup, and wait until nothing is copied into it.
pub fn halt(store: &Arc<Mutex<Store>>, id: &ThreadId) -> Result<(), ProtoError> {
    for _ in 0..1000 {
        {
            let mut st = lock(store);
            if let Some(s) = st.setup(id).filter(|s| s.ended_at.is_none()) {
                st.change_setup(id, s.started_at, |s| {
                    let open = s.steps.iter_mut().find(|s| s.state != StepState::Done);
                    if let Some(step) = open {
                        step.state = StepState::Failed(STOPPED.into());
                    }
                    s.ended_at = Some(now_ms());
                })?;
            }
            if !st.copying.contains(id) {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(bad("files are still being copied into the worktree"))
}

// ---- the store ----

fn find(db: &Connection, id: &ThreadId) -> Result<Option<SetupState>, ProtoError> {
    let json: Option<String> = db
        .prepare_cached("SELECT json FROM setups WHERE thread_id = ?1")
        .and_then(|mut q| q.query_row([&id.0], |r| r.get(0)).optional())
        .map_err(internal)?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

fn put(tx: &Transaction<'_>, events: &mut Vec<SeqEvent>, s: SetupState) -> Result<(), ProtoError> {
    let json = serde_json::to_string(&s).map_err(internal)?;
    tx.execute(
        "INSERT INTO setups(thread_id, json) VALUES (?1, ?2)
         ON CONFLICT(thread_id) DO UPDATE SET json = ?2",
        params![s.thread_id.0, json],
    )
    .map_err(internal)?;
    let thread_id = s.thread_id.clone();
    let setup = Some(s);
    append(tx, events, Event::SetupChanged { thread_id, setup })
}

/// Forget the thread's setup, whatever it is at.
pub fn clear(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    id: &ThreadId,
) -> Result<(), ProtoError> {
    let n = tx
        .execute("DELETE FROM setups WHERE thread_id = ?1", [&id.0])
        .map_err(internal)?;
    if n == 0 {
        return Ok(());
    }
    let (thread_id, setup) = (id.clone(), None);
    append(tx, events, Event::SetupChanged { thread_id, setup })
}

/// A turn begins. The one after the first no longer needs to know how the worktree was made.
pub fn began(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    id: &ThreadId,
    first: bool,
) -> Result<(), ProtoError> {
    if first || find(tx, id)?.is_none_or(|s| s.ended_at.is_none()) {
        return Ok(());
    }
    clear(tx, events, id)
}

/// The commands of the server before this one are gone. What they were at begins again.
pub fn set_up(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(SCHEMA)?;
    let mut q = db.prepare("SELECT json FROM setups")?;
    let all: Vec<String> = q.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for mut s in all
        .iter()
        .filter_map(|j| serde_json::from_str::<SetupState>(j).ok())
    {
        for step in &mut s.steps {
            step.run = None;
            if step.state == StepState::Runs {
                step.state = StepState::Waits;
            }
        }
        let json = serde_json::to_string(&s).unwrap_or_default();
        db.execute(
            "UPDATE setups SET json = ?2 WHERE thread_id = ?1",
            params![s.thread_id.0, json],
        )?;
    }
    Ok(())
}

impl Store {
    pub fn setup(&self, id: &ThreadId) -> Option<SetupState> {
        find(self.db(), id).ok().flatten()
    }

    pub fn setups(&self) -> Result<Vec<SetupState>, ProtoError> {
        let all: Vec<String> = self
            .db()
            .prepare("SELECT json FROM setups ORDER BY rowid")
            .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
            .map_err(internal)?;
        let all = all.iter().filter_map(|j| serde_json::from_str(j).ok());
        Ok(all.collect())
    }

    /// Whether what is sent to the thread waits for its worktree.
    pub fn setup_waits(&self, id: &ThreadId) -> bool {
        self.setup(id).is_some_and(|s| s.waits)
    }

    fn put_setup(&mut self, s: SetupState) -> Result<(), ProtoError> {
        self.mutate(|tx, events| put(tx, events, s))?;
        self.setup_news.notify_one();
        Ok(())
    }

    /// Change the setup that began `at`, unless another one took its place. Whether the thread's
    /// messages waited for it until this change.
    fn change_setup(
        &mut self,
        id: &ThreadId,
        at: i64,
        change: impl FnOnce(&mut SetupState),
    ) -> Result<bool, ProtoError> {
        self.mutate(|tx, events| {
            let Some(mut s) = find(tx, id)?.filter(|s| s.started_at == at) else {
                return Ok(false);
            };
            let waited = s.waits;
            change(&mut s);
            let freed = waited && !s.waits;
            put(tx, events, s)?;
            Ok(freed)
        })
    }
}

/// The repository's commands are not trusted: none of them runs. While the first message waits,
/// all stops here until the user has looked at them.
fn lock_shared(s: &mut SetupState) {
    for step in &mut s.steps {
        if matches!(step.work, SetupWork::Shared { .. }) && step.state != StepState::Done {
            step.state = StepState::Locked;
        }
    }
    if s.waits {
        s.ended_at = Some(now_ms());
    }
}

// ---- going through the steps ----

/// Runs until the server stops: takes up every setup that has not ended.
pub async fn tend(core: Arc<Core>) {
    let news = lock(&core.store).setup_news.clone();
    let going: Arc<Mutex<HashSet<(ThreadId, i64)>>> = Default::default();
    while !core.auto.stopped() {
        let open = lock(&core.store).setups().unwrap_or_default();
        for s in open.into_iter().filter(|s| s.ended_at.is_none()) {
            let key = (s.thread_id, s.started_at);
            if !lock(&going).insert(key.clone()) {
                continue;
            }
            let (core, going) = (core.clone(), going.clone());
            tokio::spawn(async move {
                if let Err(e) = core.set_up(&key.0, key.1).await {
                    eprintln!("setup of a worktree: {}", e.message);
                }
                lock(&going).remove(&key);
            });
        }
        tokio::select! {
            () = news.notified() => {}
            () = core.auto.until_stopped() => return,
        }
    }
}

impl Core {
    async fn set_up(&self, id: &ThreadId, at: i64) -> Result<(), ProtoError> {
        loop {
            let s = lock(&self.store).setup(id);
            let Some(s) = s.filter(|s| s.started_at == at && s.ended_at.is_none()) else {
                return Ok(());
            };
            // What stays locked is left out: the user said "Start anyway".
            let open = |s: &SetupStep| !matches!(s.state, StepState::Done | StepState::Locked);
            let next = s.steps.iter().position(open);
            let Some(ix) = next else {
                let end = |s: &mut SetupState| {
                    s.ended_at = Some(now_ms());
                    s.waits = false;
                };
                if lock(&self.store).change_setup(id, at, end)? {
                    self.send_queued(id).await;
                }
                return Ok(());
            };
            let work = s.steps[ix].work.clone();
            if matches!(work, SetupWork::Shared { .. }) && !self.trusted_here(id).await? {
                lock(&self.store).change_setup(id, at, lock_shared)?;
                continue;
            }
            let done = match &work {
                SetupWork::Copy { .. } => self.copy_into(id, at, ix).await,
                SetupWork::Action { name, run } | SetupWork::Shared { name, run } => {
                    let (name, run) = (name.clone(), run.clone());
                    self.run_for(id, at, ix, name, run).await.map(|()| work)
                }
            };
            // It was the server that ended it: the next one begins it again.
            if self.auto.stopped() {
                return Ok(());
            }
            lock(&self.store).change_setup(id, at, |s| match done {
                // Ended meanwhile (`halt`).
                _ if s.ended_at.is_some() => {}
                Ok(work) => {
                    s.steps[ix].work = work;
                    s.steps[ix].state = StepState::Done;
                }
                Err(why) => {
                    s.steps[ix].state = StepState::Failed(why);
                    s.ended_at = Some(now_ms());
                }
            })?;
        }
    }

    /// Whether the file in the thread's folder is trusted as it is now. The run itself looks again.
    async fn trusted_here(&self, id: &ThreadId) -> Result<bool, ProtoError> {
        let (store, id) = (self.store.clone(), id.clone());
        let looked = tokio::task::spawn_blocking(move || {
            let found = repo_actions::of(&store, &id)?;
            Ok(found.is_some_and(|(project, _, r)| lock(&store).trusts(&project, &r.hash)))
        });
        looked.await.map_err(internal)?
    }

    async fn copy_into(&self, id: &ThreadId, at: i64, ix: usize) -> Result<SetupWork, String> {
        let (store, id) = (self.store.clone(), id.clone());
        let stop = self.auto.stop_signal();
        let copied = tokio::task::spawn_blocking(move || {
            let (project, ctx, waited) = {
                let mut st = lock(&store);
                st.change_setup(&id, at, |s| s.steps[ix].state = StepState::Runs)
                    .map_err(|e| e.message)?;
                let project = project_of(&st, &id).map_err(|e| e.message)?;
                let ctx = st.ctx(&id).map_err(|e| e.message)?;
                let waited = st.setup_waits(&id);
                st.copying.insert(id.clone());
                (project, ctx, waited)
            };
            let _copying = Copying(&store, &id);
            let Workspace::Worktree { path, .. } = &ctx.thread.workspace else {
                return Err("the thread has no worktree any more".to_owned());
            };
            let from = project.folder().ok_or("the project has no folder")?;
            let (from, to) = (Path::new(from), Path::new(path));
            // "Start anyway", the end of the setup and that of the server stop it.
            let go = || {
                let s = lock(&store).setup(&id).filter(|s| s.started_at == at);
                let on = s.is_some_and(|s| s.ended_at.is_none() && (s.waits || !waited));
                on && !*stop.borrow()
            };
            let copied = copy(from, to, &project.setup.copy, BYTES_MAX, &go);
            copied.map_err(|e| match go() {
                true => format!("{e:#}"),
                false => STOPPED.to_owned(),
            })
        });
        let mut files = copied.await.map_err(|e| e.to_string())??;
        let count = files.len() as u32;
        files.truncate(NAMES_MAX);
        Ok(SetupWork::Copy { files, count })
    }

    async fn run_for(
        &self,
        id: &ThreadId,
        at: i64,
        ix: usize,
        name: String,
        command: String,
    ) -> Result<(), String> {
        let (runs, store) = (self.terminals.runs.clone(), self.store.clone());
        let thread = id.clone();
        let entry = tokio::task::spawn_blocking(move || {
            let entry = runs.begin_setup(&thread, at, &name, &command)?;
            let run = entry.run().id;
            lock(&store).change_setup(&thread, at, |s| {
                s.steps[ix].state = StepState::Runs;
                s.steps[ix].run = Some(run);
            })?;
            Ok::<_, ProtoError>(entry)
        });
        let entry = entry.await.map_err(|e| e.to_string())?;
        let entry = entry.map_err(|e| e.message)?;
        entry.wait(Duration::ZERO, Duration::MAX).await;
        match entry.run().code {
            Some(0) => Ok(()),
            Some(code) => Err(format!("exit code {code}")),
            None => Err(STOPPED.to_owned()),
        }
    }

    /// `Request::SkipSetup`: what waits goes to the agent now. A copy that is under way stops,
    /// which ends the setup; else it goes on, without the repository's commands if they are not
    /// trusted.
    pub(crate) async fn skip_setup(&self, id: &ThreadId) -> Result<(), ProtoError> {
        let freed = {
            let mut st = lock(&self.store);
            let s = st.setup(id);
            let at = s.map(|s| s.started_at);
            let at = at.ok_or_else(|| bad("this thread's worktree is ready"))?;
            let freed = st.change_setup(id, at, |s| {
                s.waits = false;
                let is = |state: fn(&StepState) -> bool| s.steps.iter().any(|s| state(&s.state));
                let failed = is(|s| matches!(s, StepState::Failed(_)));
                if s.ended_at.is_some() && is(|s| *s == StepState::Locked) && !failed {
                    s.ended_at = None;
                    // Another setup to `tend`, which may not be done with this one yet.
                    s.started_at = now_ms().max(s.started_at + 1);
                }
            })?;
            st.setup_news.notify_one();
            freed
        };
        if freed {
            self.send_queued(id).await;
        }
        Ok(())
    }
}

/// Takes the thread off `Store::copying` in the end, however that comes.
struct Copying<'a>(&'a Arc<Mutex<Store>>, &'a ThreadId);

impl Drop for Copying<'_> {
    fn drop(&mut self) {
        lock(self.0).copying.remove(self.1);
    }
}

// ---- copying ----

/// What git ignores in `project` and its `.worktreeinclude`, else `own`, names.
fn chosen(project: &Path, own: &[String]) -> anyhow::Result<Vec<String>> {
    let ignored = |by: Vec<String>| {
        let mut args = vec!["ls-files", "-z", "--others", "--ignored"];
        args.extend(by.iter().map(String::as_str));
        let out = git::run_git(project, &args, LOOK)?;
        if !out.ok {
            anyhow::bail!("git ls-files: {}", out.stderr.trim());
        }
        Ok(git::paths(&out.stdout))
    };
    let mut files = ignored(match actions::read(project, INCLUDE) {
        Some(_) => vec![format!("--exclude-from={INCLUDE}")],
        None if own.is_empty() => return Ok(Vec::new()),
        None => own.iter().map(|p| format!("--exclude={p}")).collect(),
    })?;
    if files.is_empty() {
        return Ok(files);
    }
    // Untracked files that git does not ignore are work of somebody, not settings.
    let all: HashSet<String> = ignored(vec!["--exclude-standard".into()])?
        .into_iter()
        .collect();
    files.retain(|f| all.contains(f));
    if files.len() > FILES_MAX {
        anyhow::bail!("more than {FILES_MAX} files are to be copied; name fewer");
    }
    // A folder is another repository.
    files.retain(|f| {
        let mut parts = Path::new(f).components();
        !f.ends_with('/') && parts.all(|c| matches!(c, Component::Normal(_)))
    });
    Ok(files)
}

/// Copy the files that are [`chosen`] to the worktree at `to`. Never over a file that is there, and
/// never through a link: the worktree's files are the repository's, and a link in it could lead
/// anywhere. At most `max` bytes, and only while `go` says so. Gives the files copied.
fn copy(
    project: &Path,
    to: &Path,
    own: &[String],
    max: u64,
    go: &dyn Fn() -> bool,
) -> anyhow::Result<Vec<String>> {
    let files = chosen(project, own)?;
    let size = |f: &String| fs::symlink_metadata(project.join(f)).map_or(0, |m| m.len());
    let all: u64 = files.iter().map(size).sum();
    let mb = |bytes: u64| bytes.div_ceil(1_000_000);
    if all > max {
        anyhow::bail!(
            "{} MB are to be copied, more than the {} MB that go into a worktree; name fewer files",
            mb(all),
            mb(max)
        );
    }
    let (mut copied, mut left) = (Vec::new(), max);
    for name in files {
        let done = copy_one(project, to, Path::new(&name), &mut left, go);
        if done.map_err(|e| anyhow::anyhow!("cannot copy {name}: {e}"))? {
            copied.push(name);
        }
    }
    Ok(copied)
}

/// `root/rel`, if every folder on the way is a real one; with `make`, those missing are made.
fn way(root: &Path, rel: &Path, make: bool) -> io::Result<Option<PathBuf>> {
    let mut at = root.to_path_buf();
    for part in rel.parent().into_iter().flat_map(Path::components) {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => return Ok(None),
            Err(e) if make && e.kind() == io::ErrorKind::NotFound => fs::create_dir(&at)?,
            Err(e) => return Err(e),
        }
    }
    Ok(Some(root.join(rel)))
}

fn copy_one(
    project: &Path,
    to: &Path,
    rel: &Path,
    left: &mut u64,
    go: &dyn Fn() -> bool,
) -> io::Result<bool> {
    if !go() {
        return Err(io::Error::other(STOPPED));
    }
    let Some(from) = way(project, rel, false)? else {
        return Ok(false);
    };
    if !fs::symlink_metadata(&from)?.is_file() {
        return Ok(false);
    }
    let Some(target) = way(to, rel, true)? else {
        return Ok(false);
    };
    let mut source = fs::File::open(&from)?;
    // Fails on anything that is there, also on a link that leads nowhere.
    let new = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target);
    let mut file = match new {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        new => new?,
    };
    let wrote = (|| {
        // Before there is anything to read in it.
        #[cfg(unix)]
        file.set_permissions(source.metadata()?.permissions())?;
        loop {
            let n = io::copy(&mut (&mut source).take(PIECE), &mut file)?;
            if n == 0 {
                return file.flush();
            }
            // One that grows meanwhile.
            *left = left
                .checked_sub(n)
                .ok_or_else(|| io::Error::other("it is too much for a worktree"))?;
            if !go() {
                return Err(io::Error::other(STOPPED));
            }
        }
    })();
    if let Err(e) = wrote {
        drop(file);
        let _ = fs::remove_file(&target);
        return Err(e);
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn repo() -> (PathBuf, PathBuf) {
        let dir = crate::temp::temp_dir("setup");
        let (project, tree) = (dir.join("project"), dir.join("tree"));
        for d in [&project, &tree] {
            fs::create_dir_all(d).unwrap();
        }
        git::ok(&project, &["init", "-q"]).unwrap();
        let write = |name: &str, text: &str| {
            let path = project.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        write(".gitignore", ".env*\nlocal/\n*.key\n");
        write(".env", "A=1");
        write(".env.local", "B=2");
        write("notes.txt", "not ignored");
        write("local/deep/a.json", "{}");
        write("app/b.key", "secret");
        (project, tree)
    }

    /// As the server copies.
    fn copy(project: &Path, to: &Path, own: &[String]) -> anyhow::Result<Vec<String>> {
        super::copy(project, to, own, BYTES_MAX, &|| true)
    }

    /// Not from where the server runs: here, this crate's own folder.
    #[test]
    fn a_project_without_a_folder_copies_nothing() {
        assert!(Path::new("Cargo.toml").exists());
        let mut p = Project {
            id: bunshn_protocol::ProjectId("p".into()),
            path: String::new(),
            name: "Trip".into(),
            default_thread_id: ThreadId("t".into()),
            single_thread: false,
            folders: Vec::new(),
            steering: String::new(),
            actions: Vec::new(),
            setup: ProjectSetup {
                copy: vec!["Cargo.toml".into()],
            },
            update_method: Default::default(),
        };
        assert_eq!(steps(&p, None), []);
        p.path = "/p".into();
        assert!(matches!(steps(&p, None)[0].work, SetupWork::Copy { .. }));
    }

    #[test]
    fn too_much_is_not_copied_at_all() {
        let (project, tree) = repo();
        fs::write(project.join("local/big"), vec![b'x'; 3 << 20]).unwrap();
        let own = list(&[".env*", "local/"]);
        let max = 2_000_000;
        let why = super::copy(&project, &tree, &own, max, &|| true).unwrap_err();
        let why = why.to_string();
        assert!(
            why.starts_with("4 MB are to be copied, more than the 2 MB"),
            "{why}"
        );
        assert_eq!(fs::read_dir(&tree).unwrap().count(), 0);
        // Nor what is too much only once it is read.
        let (rel, mut left) = (Path::new("local/big"), max);
        assert!(copy_one(&project, &tree, rel, &mut left, &|| true).is_err());
        assert!(!tree.join(rel).exists());
        assert_eq!(copy(&project, &tree, &own).unwrap().len(), 4);
    }

    #[test]
    fn a_copy_stops_within_a_file() {
        let (project, tree) = repo();
        fs::write(project.join("local/big"), vec![b'x'; 9 << 20]).unwrap();
        // Before the file, and after each of its first two pieces.
        let asked = std::cell::Cell::new(0);
        let go = || {
            asked.set(asked.get() + 1);
            asked.get() < 3
        };
        let own = list(&["local/big"]);
        assert!(super::copy(&project, &tree, &own, BYTES_MAX, &go).is_err());
        assert_eq!(asked.get(), 3);
        assert!(
            !tree.join("local/big").exists(),
            "nothing half copied stays"
        );
    }

    fn list(patterns: &[&str]) -> Vec<String> {
        patterns.iter().map(|p| p.to_string()).collect()
    }

    #[test]
    fn only_ignored_files_that_are_named_are_copied() {
        let (project, tree) = repo();
        fs::write(tree.join(".env"), "mine").unwrap();
        let own = list(&[".env*", "notes.txt", "local/"]);
        let copied = copy(&project, &tree, &own).unwrap();
        assert_eq!(copied, [".env.local", "local/deep/a.json"]);
        let read = |name: &str| fs::read_to_string(tree.join(name)).unwrap();
        assert_eq!(read(".env"), "mine", "never over a file");
        assert_eq!(read(".env.local"), "B=2");
        assert!(!tree.join("notes.txt").exists() && !tree.join("app").exists());
        // Again: nothing is left to do.
        assert!(copy(&project, &tree, &own).unwrap().is_empty());
        // The repository's own list counts instead.
        fs::write(project.join(INCLUDE), "# keys\n*.key\n").unwrap();
        assert_eq!(copy(&project, &tree, &own).unwrap(), ["app/b.key"]);
    }

    fn link(to: &Path, at: &Path) {
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, at).unwrap();
        // A junction needs no rights of an administrator.
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("cmd");
            let made = cmd.args(["/c", "mklink", "/J"]).arg(at).arg(to).output();
            assert!(made.unwrap().status.success());
        }
    }

    #[test]
    fn nothing_is_copied_through_a_link() {
        let (project, tree) = repo();
        let outside = tree.with_file_name("outside");
        fs::create_dir_all(outside.join("deep")).unwrap();
        link(&outside, &tree.join("local"));
        assert!(
            copy(&project, &tree, &list(&["local/"]))
                .unwrap()
                .is_empty()
        );
        assert!(fs::read_dir(outside.join("deep")).unwrap().next().is_none());

        // Nor is one followed in the project.
        fs::write(outside.join("c.key"), "x").unwrap();
        link(&outside, &project.join("linked"));
        let copied = copy(&project, &tree, &list(&["*.key"])).unwrap();
        assert_eq!(copied, ["app/b.key"]);
    }

    #[test]
    fn the_list_takes_only_what_can_be_seen() {
        let set = |copy: &[&str]| checked(ProjectSetup { copy: list(copy) });
        assert_eq!(
            set(&[" .env ", ".env", "config/*.local"]).unwrap().copy,
            [".env", "config/*.local"]
        );
        for bad in ["", "# x", "a\nb", "a\u{202e}b", &"x".repeat(500)] {
            assert!(set(&[bad]).is_err(), "{bad:?}");
        }
        let many: Vec<String> = (0..=MAX_COPY_PATTERNS).map(|n| n.to_string()).collect();
        assert!(checked(ProjectSetup { copy: many }).is_err());
    }
}
