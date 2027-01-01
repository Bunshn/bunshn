//! `ClientMsg::Update`: this server updates itself on a client's ask. It finds, downloads and
//! checks the release (`bunshn-update`), waits until nothing is at work, and has the desktop app
//! that started it restart, which installs the download as it does its own.

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use bunshn_protocol::{
    EphemeralEvent, PROTOCOL_VERSION, ServerMsg, ThreadId, UpdateAsk, UpdateState, UpdateStep,
    write_frame,
};
use bunshn_update::{Folder, Got, Hold, Source, Version};

use crate::{
    Core,
    provider::ProviderAdapter as _,
    store::{Store, lock},
};

/// How long a look at the releases is good for.
const LOOK: Duration = Duration::from_secs(60);
/// How often a waiting update looks whether the work is done.
const WAIT: Duration = Duration::from_millis(500);
/// How long the desktop app has to quit once told to.
pub const RESTART: Duration = Duration::from_secs(60);

/// How much of what is at work is named; the rest is counted.
const NAMED: usize = 4;

/// What a restart would end.
struct Work {
    /// What an update waits for, each in words.
    holds: Vec<String>,
    /// What it does not wait for, but the user should know of.
    stop: Option<String>,
}

impl Work {
    fn words(self) -> String {
        let more = self.holds.len().saturating_sub(NAMED);
        let mut named: Vec<_> = self.holds.into_iter().take(NAMED).collect();
        if more > 0 {
            named.push(format!("and {more} more"));
        }
        let named = Some(named.join(", ")).filter(|n| !n.is_empty());
        let words: Vec<_> = named.into_iter().chain(self.stop).collect();
        words.join(". ")
    }
}

/// The first line of `text`, at most `most` characters.
fn short(text: &str, most: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    let mut short: String = line.chars().take(most).collect();
    if short.len() < line.len() {
        short.push('…');
    }
    short
}

const NOT_HERE: &str = "This server does not update itself";

/// What this server can update. `None` for `why` means it can.
#[derive(Clone)]
pub struct Setup {
    /// The version of this install; `None` for one that has no releases.
    pub current: Option<Version>,
    pub source: Source,
    /// The programs that the desktop app which started this server runs from.
    pub folder: Option<Folder>,
    /// Why only someone at that computer can update it.
    pub why: Option<String>,
    /// How long the desktop app has to quit (`RESTART`).
    pub restart: Duration,
}

impl Setup {
    /// For a server program: only one that the desktop app beside it started can be updated.
    pub fn of_program(started_by_desktop: bool) -> Self {
        let current = bunshn_update::current();
        let folder = Folder::beside_server().filter(|_| started_by_desktop);
        let why = if current.is_none() {
            Some("This build of Bunshn does not update itself")
        } else if !started_by_desktop {
            Some("No Bunshn app on that computer started this server")
        } else {
            match &folder {
                None => Some("The Bunshn app is not beside this server"),
                Some(f) => f.hold().map(|hold| match hold {
                    Hold::Move => "Bunshn has to be moved to Applications on that Mac first",
                    Hold::Cannot => "This copy cannot replace its own files there",
                }),
            }
        };
        Self {
            current,
            source: Source::real(),
            folder,
            why: why.map(str::to_owned),
            restart: RESTART,
        }
    }
}

type Newest = Result<Option<(Version, Option<u32>)>, String>;

struct Job {
    /// Tells this job from one asked for after it was cancelled.
    id: u64,
    to: Version,
    protocol: Option<u32>,
    step: UpdateStep,
    /// Do not wait for the work to end.
    now: bool,
    /// The download is this job's: there was none before it.
    fetched: bool,
    task: Option<tokio::task::AbortHandle>,
}

#[derive(Default)]
struct State {
    setup: Option<Setup>,
    looked: Option<(Instant, Newest)>,
    job: Option<Job>,
    /// The `id` of the last job.
    jobs: u64,
    /// Why the last try did not work.
    failed: Option<String>,
}

#[derive(Default)]
pub(crate) struct Updates {
    state: Mutex<State>,
    /// One look at a time.
    looking: tokio::sync::Mutex<()>,
}

/// Commit job `id` to its restart: that it was not cancelled, the last look at the threads and
/// `restarting` in one step. The state stays locked throughout, so a cancel comes before all of
/// it or finds the job `Restarting`. `None`: cancelled. `Some(false)`: a turn has begun, wait on.
fn commit(state: &Mutex<State>, store: &Mutex<Store>, id: u64) -> Option<bool> {
    let mut state = lock(state);
    let job = state.job.as_mut().filter(|j| j.id == id)?;
    // The lock that starts a turn: none begins between the look and `restarting`.
    let mut store = lock(store);
    let idle = store
        .threads()
        .is_ok_and(|t| t.iter().all(|t| store.free(t)));
    if !job.now && !idle {
        return Some(false);
    }
    store.restarting = true;
    job.step = UpdateStep::Restarting;
    // Not to be lost among streaming output. Only this machine's own client gets it.
    store.kept(EphemeralEvent::RestartToUpdate);
    Some(true)
}

/// Lets prompts run again however the wait for the restart ends.
struct Restarting(Arc<Mutex<Store>>);

impl Drop for Restarting {
    fn drop(&mut self) {
        lock(&self.0).restarting = false;
    }
}

/// Nothing here can update; `why` says so to the user.
pub(crate) fn by_hand(why: &str) -> UpdateState {
    UpdateState {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        protocol: PROTOCOL_VERSION,
        next: None,
        next_protocol: None,
        step: UpdateStep::ByHand,
        words: why.to_owned(),
    }
}

impl Updates {
    pub(crate) fn set_up(&self, setup: Setup) {
        lock(&self.state).setup = Some(setup);
    }

    async fn newest(&self, current: Version, source: &Source) -> Newest {
        let _one = self.looking.lock().await;
        if let Some((at, found)) = &lock(&self.state).looked
            && at.elapsed() < LOOK
        {
            return found.clone();
        }
        let found = async {
            let Some(v) = source.find(current).await? else {
                return anyhow::Ok(None);
            };
            // Without its list there is nothing to warn about, and the download says why.
            let protocol = source.protocol(v).await.ok().flatten();
            Ok(Some((v, protocol)))
        }
        .await
        .map_err(|e| format!("{e:#}"));
        lock(&self.state).looked = Some((Instant::now(), found.clone()));
        found
    }
}

impl Core {
    /// What a restart would end.
    fn at_work(&self) -> Work {
        let (threads, working) = {
            let st = lock(&self.store);
            let threads = st.threads().unwrap_or_default();
            // Questions that wait are kept.
            let working = threads.iter().filter(|t| !st.free(t)).cloned();
            let working: Vec<_> = working.collect();
            (threads, working)
        };
        let name = |id: &ThreadId| {
            let title = threads.iter().find(|t| t.id == *id).map(|t| &*t.title);
            match title.filter(|t| !t.is_empty()) {
                Some(title) => format!("“{}”", short(title, 30)),
                None => "a thread".to_owned(),
            }
        };
        let timers = self.claude.timers();
        let mut holds = Vec::new();
        holds.extend(
            working
                .iter()
                .map(|t| format!("{} is working", name(&t.id))),
        );
        let wakeups = timers.wakeups.iter();
        holds.extend(wakeups.map(|id| format!("{} waits for a wakeup", name(id))));
        for (id, command) in self.terminals.runs.going() {
            holds.push(format!("{} runs {}", name(&id), short(&command, 40)));
        }
        let mut left = self.claude.left_at_work();
        left.extend(self.codex.left_at_work());
        left.extend(self.opencode.left_at_work());
        left.extend(self.grok.left_at_work());
        left.extend(self.antigravity.left_at_work());
        holds.extend(left.into_iter().map(|l| {
            let whose = l.thread.map_or_else(|| "Codex".to_owned(), |id| name(&id));
            format!("{whose} left {} running", short(&l.what, 40))
        }));
        let open = self.terminals.open_threads();
        holds.extend(
            open.iter()
                .map(|id| format!("a terminal is open in {}", name(id))),
        );
        let stop = (!timers.crons.is_empty()).then(|| {
            let names: Vec<_> = timers.crons.iter().take(NAMED).map(name).collect();
            format!(
                "Timers in {} stop until that thread's next prompt",
                names.join(" and ")
            )
        });
        Work { holds, stop }
    }

    /// Answer one ask.
    pub(crate) async fn update(self: &Arc<Self>, ask: UpdateAsk) -> UpdateState {
        let Some(setup) = lock(&self.updates.state).setup.clone() else {
            return by_hand(NOT_HERE);
        };
        match ask {
            UpdateAsk::Look => {}
            UpdateAsk::Cancel => self.cancel(&setup),
            UpdateAsk::WhenIdle | UpdateAsk::Now => self.start(&setup, ask == UpdateAsk::Now).await,
        }
        self.state_of(&setup).await
    }

    async fn state_of(&self, setup: &Setup) -> UpdateState {
        let mut state = by_hand("");
        state.step = UpdateStep::Newest;
        // A new version is on trial: it may yet go back.
        if setup.folder.as_ref().is_some_and(Folder::on_trial) {
            state.step = UpdateStep::Restarting;
            return state;
        }
        let job = lock(&self.updates.state)
            .job
            .as_ref()
            .map(|j| (j.to, j.protocol, j.step, j.now));
        if let Some((to, protocol, mut step, now)) = job {
            // "Update now": nothing is waited for any more.
            if now && step == UpdateStep::Waiting {
                step = UpdateStep::Restarting;
            }
            state.next = Some(to.to_string());
            state.next_protocol = protocol;
            state.step = step;
            if step == UpdateStep::Waiting {
                state.words = self.at_work().words();
            }
            return state;
        }
        let found = match setup.current {
            Some(current) => self.updates.newest(current, &setup.source).await,
            None => Ok(None),
        };
        if let Ok(Some((v, protocol))) = &found {
            state.next = Some(v.to_string());
            state.next_protocol = *protocol;
        }
        if let Some(why) = &setup.why {
            state.step = UpdateStep::ByHand;
            state.words.clone_from(why);
            return state;
        }
        let bad = setup.folder.as_ref().and_then(Folder::bad);
        let next = found.as_ref().ok().and_then(|f| f.map(|(v, _)| v));
        // Downloaded, but the app could not install it at its start.
        let stuck = setup
            .folder
            .as_ref()
            .and_then(Folder::stuck)
            .filter(|(v, _)| setup.current.is_some_and(|c| v.follows(c)));
        let failed = lock(&self.updates.state).failed.clone();
        if let Some((v, why)) = stuck
            && next.is_none_or(|n| n == v)
        {
            state.step = UpdateStep::Failed;
            state.words = format!(
                "{v} could not be installed there, {} stays ({why})",
                state.version
            );
            return state;
        }
        (state.step, state.words) = match (bad, failed, found) {
            // Unless there is a newer one than the one that did not work.
            (Some((v, why)), _, _) if next.is_none_or(|n| n == v) => (
                UpdateStep::Failed,
                format!("{v} did not work there, {} is back ({why})", state.version),
            ),
            (_, Some(why), _) => (UpdateStep::Failed, why),
            (_, _, Err(why)) => (UpdateStep::Failed, why),
            (_, _, Ok(None)) => (UpdateStep::Newest, String::new()),
            // What "Update now" would stop.
            (_, _, Ok(Some(_))) => (UpdateStep::Available, self.at_work().words()),
        };
        state
    }

    /// Start the one job, or hurry the one that waits.
    async fn start(self: &Arc<Self>, setup: &Setup, now: bool) {
        let (Some(current), Some(folder), None) = (setup.current, setup.folder.clone(), &setup.why)
        else {
            return;
        };
        let found = self.updates.newest(current, &setup.source).await;
        let mut state = lock(&self.updates.state);
        if let Some(job) = &mut state.job {
            job.now |= now;
            return;
        }
        state.failed = None;
        let (to, protocol) = match found {
            Ok(Some(found)) => found,
            Ok(None) => return,
            Err(why) => {
                state.failed = Some(why);
                // Asked again, it looks again.
                state.looked = None;
                return;
            }
        };
        // Asked for again: what stopped it last time may be gone.
        folder.forget_stuck();
        state.jobs += 1;
        let id = state.jobs;
        state.job = Some(Job {
            id,
            to,
            protocol,
            step: UpdateStep::Downloading,
            now,
            fetched: false,
            task: None,
        });
        let (core, source, restart) = (self.clone(), setup.source.clone(), setup.restart);
        let task = tokio::spawn(async move {
            let done = core
                .run_job(id, &folder, &source, current, to, restart)
                .await;
            let mut state = lock(&core.updates.state);
            // Cancelled, and perhaps asked for again since: not this one's to end.
            if state.job.as_ref().is_none_or(|j| j.id != id) {
                return;
            }
            state.job = None;
            state.failed = done.err().map(|e| format!("{e:#}"));
        });
        if let Some(job) = &mut state.job {
            job.task = Some(task.abort_handle());
        }
    }

    async fn run_job(
        &self,
        id: u64,
        folder: &Folder,
        source: &Source,
        current: Version,
        to: Version,
        restart: Duration,
    ) -> Result<()> {
        if !folder.has(source, current, to) {
            let none = !folder.holds_a_download();
            if let Some(job) = lock(&self.updates.state).job.as_mut() {
                job.fetched = none;
            }
            let got = folder.fetch_from(source, to).await?;
            anyhow::ensure!(got == Got::Ready, "this copy cannot replace itself");
        }
        if let Some(job) = lock(&self.updates.state).job.as_mut() {
            job.step = UpdateStep::Waiting;
        }
        loop {
            let now = lock(&self.updates.state)
                .job
                .as_ref()
                .filter(|j| j.id == id)
                .map(|j| j.now);
            let Some(now) = now else { return Ok(()) };
            if now || self.at_work().holds.is_empty() {
                // One of an earlier time says nothing about this one.
                folder.take_refusal();
                match commit(&self.updates.state, &self.store, id) {
                    None => return Ok(()),
                    Some(true) => break,
                    Some(false) => {}
                }
            }
            tokio::time::sleep(WAIT).await;
        }
        let restarting = Restarting(self.store.clone());
        // The app quits, and this server with it.
        let refused = async {
            loop {
                tokio::time::sleep(WAIT).await;
                if let Some(why) = folder.take_refusal() {
                    return why;
                }
            }
        };
        let why = tokio::time::timeout(restart, refused).await;
        drop(restarting);
        self.resync().await;
        anyhow::bail!(why.unwrap_or_else(|_| "the Bunshn app there did not restart".into()))
    }

    fn cancel(&self, setup: &Setup) {
        let mut state = lock(&self.updates.state);
        // Too late once the app was told.
        if state
            .job
            .as_ref()
            .is_some_and(|j| j.step == UpdateStep::Restarting)
        {
            return;
        }
        state.failed = None;
        let Some(job) = state.job.take() else { return };
        if let Some(task) = job.task {
            task.abort();
        }
        // Or the next start of the app there installs it all the same. One the app downloaded,
        // or offers its user to install, is not this job's to delete.
        if let Some(folder) = &setup.folder
            && job.fetched
            && !folder.claimed()
        {
            folder.discard();
        }
    }
}

/// Answer a client that has proved itself, and see the answer out.
pub(crate) async fn answer(
    core: &std::sync::Arc<Core>,
    conn: &quinn::Connection,
    mut send: quinn::SendStream,
    ask: UpdateAsk,
) -> Result<()> {
    let state = core.update(ask).await;
    write_frame(&mut send, &ServerMsg::Update(state)).await?;
    send.finish()?;
    // The client closes once it has read this.
    let _ = tokio::time::timeout(Duration::from_secs(10), conn.closed()).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cancel_cannot_come_between_the_commit_and_restarting() {
        let dir = std::env::temp_dir().join(format!("bunshn-commit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let store = Mutex::new(Store::open(&dir.join("t.db")).unwrap());
        let state = Mutex::new(State::default());
        // Cancelled: nothing restarts.
        assert_eq!(commit(&state, &store, 1), None);
        assert!(!lock(&store).restarting);
        lock(&state).job = Some(Job {
            id: 2,
            to: Version::parse("0.6.0").unwrap(),
            protocol: None,
            step: UpdateStep::Waiting,
            now: false,
            fetched: false,
            task: None,
        });
        // Cancelled and asked for again: the old job's commit is not the new one's.
        assert_eq!(commit(&state, &store, 1), None);
        std::thread::scope(|s| {
            let held = lock(&store);
            let committing = s.spawn(|| commit(&state, &store, 2));
            std::thread::sleep(Duration::from_millis(200));
            // While it waits for the store, no cancel can take the job.
            assert!(state.try_lock().is_err());
            drop(held);
            assert_eq!(committing.join().unwrap(), Some(true));
        });
        assert!(lock(&store).restarting);
        assert_eq!(
            lock(&state).job.as_ref().unwrap().step,
            UpdateStep::Restarting
        );
        drop(store);
        let _ = std::fs::remove_dir_all(dir);
    }
}
