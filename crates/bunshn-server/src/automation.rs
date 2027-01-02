//! Automations and prompt delivery: prompts queued for busy threads, scheduled and
//! event-driven automations, and auto-continue (a child's report becomes its parent's next
//! prompt; always for a parent that is told to hand work on and end its turn).
//!
//! Every automatic prompt counts against its thread; after `MAX_AUTO_TURNS` without the user
//! writing to that thread or one above it, further automatic prompts are refused, so agents
//! prompting each other cannot loop for ever.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::Duration,
};

use bunshn_protocol::{
    Automation, AutomationTarget, ChildReport, Document, EphemeralEvent, ErrorCode, Event,
    ProtoError, ShownPlace, Thread, ThreadId, ThreadOrigin, ThreadStatus, Trigger, TurnId,
};
use chrono::{Datelike as _, Local, NaiveTime, TimeZone};
use tokio::sync::{broadcast::error::RecvError, watch};

use crate::{
    Core, IfRestarting,
    store::{bad, files_line, lock, now_ms, provider_name},
};

/// Automatic prompts a thread takes before the user must write to it, or above it, again.
pub const MAX_AUTO_TURNS: u32 = 25;
/// From this count on, `send_message` tells the sender how close the thread is to the limit.
pub const WARN_AUTO_TURNS: u32 = 20;
/// How often a held report looks at its thread, and how often in a row it must find it done:
/// Claude is briefly idle between the end of a command and its reply to it.
const HELD_POLL: Duration = Duration::from_millis(500);
const HELD_QUIET: u32 = 4;
/// How long a shared tool server nobody uses stays.
const UNUSED_TOOLS: Duration = Duration::from_secs(30 * 60);
const REPORT_MAX: usize = 8000;

/// How long, and how many, agents nobody uses stay.
#[derive(Clone, Copy, Debug)]
pub struct IdleLimits {
    /// Of a settled thread. Zero: it goes at the next tick.
    pub settled: Duration,
    /// Of a thread with a parent.
    pub sub_thread: Duration,
    /// Of any other thread.
    pub other: Duration,
    /// Idle agents kept at most; the least recently used go first.
    pub warm: usize,
}

impl Default for IdleLimits {
    fn default() -> Self {
        Self {
            settled: Duration::ZERO,
            sub_thread: Duration::from_secs(5 * 60),
            other: Duration::from_secs(15 * 60),
            warm: 4,
        }
    }
}

impl IdleLimits {
    /// The time (Unix ms) since which the agent of `thread` must be unused to be stopped.
    fn before(&self, thread: Option<&Thread>, now: i64) -> i64 {
        let stays = match thread {
            Some(t) if t.settled_at.is_some() => self.settled,
            Some(t) if t.parent_id.is_some() => self.sub_thread,
            _ => self.other,
        };
        now - stays.as_millis() as i64
    }

    /// The threads in `idle` (with when each was last used) whose agents are more than are kept.
    fn over_cap(&self, mut idle: Vec<(ThreadId, i64)>) -> HashSet<ThreadId> {
        idle.sort_by_key(|(_, used)| *used);
        let over = idle.len().saturating_sub(self.warm);
        idle.into_iter().take(over).map(|(id, _)| id).collect()
    }
}

/// Runner state kept on `Core`. Queued prompts and automatic-turn counts live in the store,
/// so they survive a restart.
pub struct Auto {
    /// Threads an agent is blocked on in `wait_thread`, and who waits: a parent that gets the
    /// reply there is not also sent it as a prompt.
    waits: Waits,
    /// Who `wait_thread` last returned the reply of a thread to, and of which turn: it can
    /// return before `turn_ended` looks at `waits`.
    collected: Mutex<HashMap<ThreadId, (Waiter, TurnId)>>,
    stop: watch::Sender<bool>,
    /// One `send_queued` at a time per thread (resync and a turn end can race).
    sending: Mutex<HashMap<ThreadId, Arc<tokio::sync::Mutex<()>>>>,
}

/// The thread that called `wait_thread`, and the turn it was in. Once that turn is over (Stop),
/// the reply reaches nobody there.
#[derive(Clone, PartialEq, Eq)]
pub struct Waiter {
    pub thread: ThreadId,
    pub turn: Option<TurnId>,
}

type Waits = Arc<Mutex<HashMap<ThreadId, Vec<Waiter>>>>;

/// Held while a `wait_thread` call is waiting.
pub struct Waiting {
    waits: Waits,
    thread: ThreadId,
    by: Waiter,
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut w = self.waits.lock().expect("waits");
        if let Some(by) = w.get_mut(&self.thread) {
            if let Some(i) = by.iter().position(|b| *b == self.by) {
                by.swap_remove(i);
            }
            if by.is_empty() {
                w.remove(&self.thread);
            }
        }
    }
}

impl Default for Auto {
    fn default() -> Self {
        Self {
            waits: Default::default(),
            collected: Default::default(),
            stop: watch::channel(false).0,
            sending: Default::default(),
        }
    }
}

impl Auto {
    pub fn waiting(&self, by: Waiter, thread: &ThreadId) -> Waiting {
        let mut waits = self.waits.lock().expect("waits");
        waits.entry(thread.clone()).or_default().push(by.clone());
        Waiting {
            waits: self.waits.clone(),
            thread: thread.clone(),
            by,
        }
    }

    pub fn is_waited_on(&self, thread: &ThreadId) -> bool {
        self.waits.lock().expect("waits").contains_key(thread)
    }

    /// `wait_thread` returned the reply of `turn`. Call while still [`Self::waiting`].
    pub fn collect(&self, by: Waiter, thread: &ThreadId, turn: TurnId) {
        let mut c = self.collected.lock().expect("collected");
        c.insert(thread.clone(), (by, turn));
    }

    /// `by` has, or is about to get, the reply of `turn`.
    fn waited_on(&self, by: &Waiter, thread: &ThreadId, turn: &TurnId) -> bool {
        // In this order: a waiter records the turn before it stops waiting.
        let waits = self.waits.lock().expect("waits");
        waits.get(thread).is_some_and(|w| w.contains(by))
            || (self.collected.lock().expect("collected").get(thread))
                .is_some_and(|(w, t)| w == by && t == turn)
    }

    pub fn stop(&self) {
        self.stop.send_replace(true);
    }

    /// Says so for as long as someone needs to know, away from here.
    pub fn stop_signal(&self) -> tokio::sync::watch::Receiver<bool> {
        self.stop.subscribe()
    }

    pub fn stopped(&self) -> bool {
        *self.stop.borrow()
    }

    pub async fn until_stopped(&self) {
        let _ = self.stop.subscribe().wait_for(|stop| *stop).await;
    }
}

/// The next time (Unix ms) after `after` that `trigger` fires; `None` for event triggers.
pub fn next_run(trigger: &Trigger, after: i64) -> Option<i64> {
    next_run_in(&Local, trigger, after)
}

fn next_run_in<Z: TimeZone>(zone: &Z, trigger: &Trigger, after: i64) -> Option<i64> {
    match *trigger {
        Trigger::Every { minutes } => Some(after + i64::from(minutes.max(1)) * 60_000),
        Trigger::Daily { minute, days } => {
            let now = zone.timestamp_millis_opt(after).single()?;
            let at = NaiveTime::from_hms_opt(u32::from(minute / 60), u32::from(minute % 60), 0)?;
            (0..=7).find_map(|d| {
                let date = now.naive_local().date() + chrono::Days::new(d);
                let wd = date.weekday().num_days_from_monday();
                if days != 0 && days & (1 << wd) == 0 {
                    return None;
                }
                // A time that the clock skips (spring) runs as the gap ends.
                let t = (0..24 * 60).find_map(|m| {
                    let at = date.and_time(at) + chrono::TimeDelta::minutes(m);
                    zone.from_local_datetime(&at).earliest()
                })?;
                (t > now).then(|| t.timestamp_millis())
            })
        }
        Trigger::TurnEnded { .. } | Trigger::NeedsApproval { .. } => None,
    }
}

/// A report that a thread still owes: of which turn, and how that ended.
pub(crate) type DueReport = (ThreadId, TurnId, bool);

impl Core {
    /// `thread` as one that calls `wait_thread` now.
    pub(crate) fn waiter(&self, thread: &ThreadId) -> Waiter {
        Waiter {
            thread: thread.clone(),
            turn: lock(&self.store).open_turn(thread),
        }
    }

    /// Send `text`, which an agent or an automation wrote, to `thread` now if it is idle, else
    /// queue it for when its turn ends. Nothing in it passes for Bunshn's words or the user's
    /// answer. Whether it was sent now, and the thread's automatic prompts so far with this one.
    pub(crate) async fn deliver(
        &self,
        thread: &ThreadId,
        text: String,
    ) -> Result<(bool, u32), ProtoError> {
        // Whoever reads the chat would take it for the user's.
        if text.trim() == crate::resume::GO_ON {
            return Err(bad("only the user has a thread go on in these words"));
        }
        let text = bunshn_protocol::not_ours(&text).into_owned();
        self.deliver_as_is(thread, text).await
    }

    /// As [`Self::deliver`], for what Bunshn wrote itself.
    async fn deliver_as_is(
        &self,
        thread: &ThreadId,
        text: String,
    ) -> Result<(bool, u32), ProtoError> {
        if bunshn_client::goals::command(&text).is_some() {
            return Err(bad("only the user gives a thread a goal"));
        }
        let (idle, count) = {
            let st = lock(&self.store);
            let count = st.charge_auto(thread)?;
            // Restarting: queued here, or `send_prompt` would keep it as the user's own.
            let idle = !st.restarting
                && !st.resume_planned(thread)
                && st.ctx(thread)?.thread.status == ThreadStatus::Idle
                && !st.has_queued(thread);
            (idle, count)
        };
        if idle {
            let keep = IfRestarting::Queue { user: false };
            match self.start_prompt(thread.clone(), text.clone(), keep).await {
                Ok(()) => return Ok((true, count)),
                // Raced with another turn starting: queue it.
                Err(e) if e.code == ErrorCode::BadRequest => {}
                Err(e) => return Err(e),
            }
        }
        let idle = {
            let mut st = lock(&self.store);
            st.queue_prompt(thread, &text, false)?;
            // A turn that ended before the insert left the queue to us.
            st.ctx(thread)?.thread.status == ThreadStatus::Idle
        };
        if idle {
            self.send_queued(thread).await;
        }
        self.claude.make_way(thread);
        Ok((false, count))
    }

    /// Validate, schedule and store `a`.
    pub(crate) async fn save_automation(
        &self,
        mut a: Automation,
    ) -> Result<Automation, ProtoError> {
        if a.name.trim().is_empty() || a.prompt.trim().is_empty() {
            return Err(bad("an automation needs a name and a prompt"));
        }
        if let Trigger::Every { minutes } = a.trigger
            && minutes < 5
        {
            return Err(bad("the shortest interval is 5 minutes"));
        }
        a.next_run = a
            .enabled
            .then(|| next_run(&a.trigger, a.last_run.unwrap_or(0).max(now_ms())))
            .flatten();
        let store = self.store.clone();
        tokio::task::spawn_blocking(move || lock(&store).put_automation(a))
            .await
            .map_err(|e| bad(e.to_string()))?
    }

    /// Run `a` once; `from` is the thread that fired an event trigger.
    pub(crate) async fn run_automation(&self, a: Automation, from: Option<&Thread>) {
        let at = now_ms();
        let res = self.fire(&a, from, at).await;
        let now = now_ms();
        // Record the run on the row as it is now: it may have been edited, disabled or deleted
        // while this one fired, and the copy taken before must not bring that back.
        let mut st = lock(&self.store);
        let Ok(mut a) = st.automation(&a.id) else {
            return;
        };
        if let Err(e) = &res
            && let Err(e) = st.fail_run(&a.id, at, &e.message)
        {
            eprintln!("automation: recording a run: {}", e.message);
        }
        a.last_run = Some(now);
        a.last_error = res.err().map(|e| e.message);
        a.next_run = a.enabled.then(|| next_run(&a.trigger, now)).flatten();
        if let Err(e) = st.put_automation(a) {
            eprintln!("automation: saving its run: {}", e.message);
        }
    }

    async fn fire(&self, a: &Automation, from: Option<&Thread>, at: i64) -> Result<(), ProtoError> {
        let mut prompt = a.prompt.clone();
        if let Some(t) = from {
            let reply = lock(&self.store).last_reply_message(&t.id);
            let reply = reply.map(|m| crate::mcp::clip_message(&m, REPORT_MAX));
            // Another thread's words: they name no skill.
            prompt = prompt
                .replace("{title}", &crate::skills::quote(&t.title))
                .replace("{thread_id}", &t.id.0)
                .replace(
                    "{result}",
                    &crate::skills::quote(&reply.unwrap_or_default()),
                );
        }
        // Also of the user's own once another thread's words make it one; not if they wrote it so.
        let filled = from.is_some() && crate::mcp::not_a_setting_command(&a.prompt).is_ok();
        if a.created_by.is_some() || filled {
            crate::mcp::not_a_setting_command(&prompt).map_err(bad)?;
        }
        let target = {
            // Under one lock: what was checked is what is made.
            let mut st = lock(&self.store);
            // Settling may have deleted it since it was read.
            st.automation(&a.id)?;
            st.automation_exceeds(a).map_err(bad)?;
            // The user's choice of agent; agents have no way to set it.
            let options = st.automation_options(&a.id)?;
            let chosen = options.provider.map(|p| (p, options.model));
            match &a.target {
                AutomationTarget::Thread(id) => id.clone(),
                AutomationTarget::NewChild(parent) => {
                    // The user's own automation is not held to what the parent may do.
                    let mut plan = st.child_plan(parent, &Default::default(), None)?;
                    if let Some((provider, model)) = chosen {
                        if provider != plan.provider || model != plan.model {
                            plan.effort = None;
                        }
                        (plan.provider, plan.model) = (provider, model);
                    }
                    st.make_child(parent, a.name.clone(), None, false, plan)?.id
                }
                AutomationTarget::NewThread => {
                    st.new_top_thread_on(&a.project_id, a.name.clone(), chosen)?
                        .id
                }
            }
        };
        if let (Some(t), AutomationTarget::NewChild(_) | AutomationTarget::NewThread) =
            (from, &a.target)
        {
            lock(&self.store).carry_auto(&t.id, &target)?;
        }
        // The prompt is that of the agent that made it, and can have a reply of `from`.
        for by in a.created_by.iter().chain(from.map(|t| &t.id)) {
            lock(&self.store).pass_web(by, &target)?;
        }
        // Before it is sent: its turn can end at once.
        lock(&self.store).add_run(&a.id, at, &target)?;
        self.deliver(&target, prompt).await.map(|_| ())
    }

    /// The user's `QueuePrompt`: queued behind any others, sent now if the thread is idle. Not
    /// charged to the automatic-turn budget; it resets it, like `SendPrompt`.
    pub(crate) async fn queue_user_prompt(
        &self,
        thread: &ThreadId,
        text: String,
    ) -> Result<(), ProtoError> {
        let (idle, held) = {
            let mut st = lock(&self.store);
            let held = st.queue_held(thread);
            st.user_wrote(thread)?;
            (st.free(&st.ctx(thread)?.thread), held)
        };
        // Idle with prompts held after a failure: this one goes now, like `SendPrompt`, and
        // the held ones wait for its turn to end well.
        if idle && held {
            self.apps.sent_here(thread);
            match self.send_prompt(thread.clone(), text.clone()).await {
                Ok(()) => {
                    // No turn will end to send the held ones.
                    if crate::commands::is_clear(&text) {
                        self.send_queued(thread).await;
                    }
                    return Ok(());
                }
                Err(e) if e.code == ErrorCode::BadRequest => {}
                Err(e) => return Err(e),
            }
        }
        let idle = {
            let mut st = lock(&self.store);
            st.queue_prompt(thread, &text, true)?;
            if let Some(id) = st.last_queued(thread) {
                self.apps.queued_here(id);
            }
            // A turn that ended before the insert left the queue to us.
            st.free(&st.ctx(thread)?.thread)
        };
        if idle && !held {
            self.send_queued(thread).await;
        }
        self.claude.make_way(thread);
        Ok(())
    }

    /// The user's `SteerPrompt` and `SendQueuedNow`: `text` goes into the running turn. Where the
    /// harness cannot take it, the turn is stopped (Grok) or ends first, and `text` goes next. In
    /// Bunshn's own goal loop it goes along with the next round.
    /// `user`: they wrote it themselves, at `written`.
    pub(crate) async fn steer(
        &self,
        thread: &ThreadId,
        text: String,
        user: bool,
        answer: bool,
        written: i64,
    ) -> Result<(), ProtoError> {
        let (mut ctx, working) = {
            let mut st = lock(&self.store);
            if user {
                st.user_wrote(thread)?;
            } else {
                st.user_sent_on(thread)?;
            }
            let ctx = st.ctx(thread)?;
            let working = !st.free(&ctx.thread) && !st.restarting;
            (ctx, working)
        };
        let command = text.starts_with('/');
        let dollar = match working && !command {
            true => Box::pin(self.dollar_skills(&ctx, &text)).await,
            false => Vec::new(),
        };
        // Claude cannot be asked about a skill in the middle of a turn: that waits for its own.
        let asks =
            ctx.thread.provider == bunshn_protocol::Provider::ClaudeCode && !dollar.is_empty();
        if working && !command && !asks {
            ctx.asked = text.clone();
            let named = crate::skills::sentence(&dollar);
            let named = named.map(|n| format!("{n}\n\n")).unwrap_or_default();
            let (turn, reads) = {
                let st = lock(&self.store);
                let turn = st.open_turn(thread);
                let reads = st.how_read(thread, turn.as_ref());
                (turn, reads)
            };
            let sent = format!("{reads}{named}{text}");
            if self.steer_turn(&ctx, &sent).await {
                let typed = (user && !answer).then_some(written);
                return lock(&self.store).steered(thread, &text, typed);
            }
            if let (Some(turn), false) = (turn, reads.is_empty()) {
                lock(&self.store).not_told(thread, &turn);
            }
        }
        let (idle, heard) = {
            let mut st = lock(&self.store);
            st.queue_first(thread, &text, user, answer, written)?;
            // A turn that ended before the insert left the queue to us.
            let idle = st.free(&st.ctx(thread)?.thread);
            // Also one from before the question: the user sends it instead of an answer.
            if idle && user {
                st.set_aside(thread)?;
            }
            (idle, !idle && !command && st.goal_hears(thread)?)
        };
        if idle {
            self.send_queued(thread).await;
        } else if working && !command && !heard && !ctx.thread.provider.steers() {
            self.stop_turn(thread).await?;
        }
        self.claude.make_way(thread);
        Ok(())
    }

    /// Send `thread`'s next queued prompt, if any (not user prompts held after a failure).
    pub(crate) async fn send_queued(&self, thread_id: &ThreadId) {
        let gate = lock(&self.auto.sending)
            .entry(thread_id.clone())
            .or_default()
            .clone();
        let _one = gate.lock().await;
        loop {
            // They go once the update has restarted the server.
            if lock(&self.store).restarting {
                return;
            }
            // While the agent asks the user something, only the user's own prompts go.
            let popped = {
                let mut st = lock(&self.store);
                let asks = st.asks(thread_id);
                st.pop_prompt(thread_id, asks)
            };
            let (next, queued) = match popped {
                Ok(Some(next)) => next,
                Ok(None) => return,
                Err(e) => return eprintln!("automation: reading the queue: {}", e.message),
            };
            self.apps.queued_goes(next.id, thread_id);
            let keep = IfRestarting::PutBack(next.clone(), queued);
            match self
                .start_prompt(thread_id.clone(), next.text.clone(), keep)
                .await
            {
                // `/clear` starts no turn, nor may `/goal` or a refused `/compact`, so the one
                // behind it goes now.
                Ok(())
                    if crate::commands::is_clear(&next.text)
                        || (bunshn_client::goals::command(&next.text).is_some()
                            || crate::provider::is_compact(&next.text))
                            && (lock(&self.store).ctx(thread_id))
                                .is_ok_and(|c| c.thread.status == ThreadStatus::Idle) =>
                {
                    continue;
                }
                Ok(()) => {}
                // Still busy (a user prompt won the race): keep it at the front.
                Err(e) => {
                    eprintln!("automation: queued prompt not sent yet: {}", e.message);
                    if let Err(e) = lock(&self.store).requeue(&next, queued) {
                        eprintln!("automation: queued prompt lost: {}", e.message);
                    }
                    self.claude.make_way(thread_id);
                }
            }
            return;
        }
    }

    /// The checkouts of the threads `held` are free again: send what was queued meanwhile, which
    /// nothing else does. A hold also keeps out whoever shares the project's other folders, so
    /// all threads of their projects are asked.
    /// Sent in a task of its own: a Stop behind this request must not wait for the snapshots.
    pub(crate) fn send_held_back(&self, held: &[ThreadId]) {
        let waiting: Vec<ThreadId> = {
            let st = lock(&self.store);
            let threads = st.threads().unwrap_or_default();
            let projects: HashSet<_> = (threads.iter().filter(|t| held.contains(&t.id)))
                .map(|t| &t.project_id)
                .collect();
            (threads.iter())
                .filter(|t| !t.archived && projects.contains(&t.project_id))
                .filter(|t| st.has_queued(&t.id))
                .map(|t| t.id.clone())
                .collect()
        };
        let Some(core) = self.me.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        tokio::spawn(async move {
            for id in waiting {
                core.go_on(&id).await;
            }
        });
    }

    /// Give the enabled time triggers that have no next run one: an old fault left weekly ones
    /// without, and `tick` skips those.
    pub(crate) fn reschedule(&self) {
        let now = now_ms();
        let mut st = lock(&self.store);
        for mut a in st.automations().unwrap_or_default() {
            if a.enabled && a.next_run.is_none() {
                a.next_run = next_run(&a.trigger, now);
                if a.next_run.is_some()
                    && let Err(e) = st.put_automation(a)
                {
                    eprintln!("automation: scheduling it again: {}", e.message);
                }
            }
        }
    }

    /// Send the next queued prompt of every idle thread, at start: the queue outlives a
    /// restart.
    pub(crate) async fn resync(&self) {
        let ids = lock(&self.store).queued_threads().unwrap_or_default();
        for id in ids {
            self.go_on(&id).await;
        }
    }

    /// A turn of `thread` ended: send its next queued prompt, report to a parent that asked
    /// for it, and fire matching automations.
    async fn turn_ended(
        self: &Arc<Self>,
        thread_id: &ThreadId,
        turn_id: &TurnId,
        ok: bool,
        error: Option<String>,
    ) {
        // After a failure the user decides; an interrupt is the user moving on.
        // The hold lasts until the user writes again (`Store::user_wrote`).
        if !ok
            && error.as_deref() != Some("interrupted")
            && let Err(e) = lock(&self.store).hold_queue(thread_id, true)
        {
            eprintln!("automation: holding the queue: {}", e.message);
        }
        if !ok && error.as_deref() != Some("interrupted") {
            self.limit_facts(thread_id, turn_id).await;
            let mut st = lock(&self.store);
            if st.limit_stop(thread_id).is_some() {
                // It goes on by itself: whoever waits for it hears of the turn that finishes.
                if st.resume_planned(thread_id) {
                    return;
                }
                if st.tell_stop(thread_id) {
                    st.report_to_parent(thread_id, false, error.as_deref());
                }
            }
        }
        // Before the next one is taken off the queue.
        let more = lock(&self.store).more_asked(thread_id);
        if self.goal_turn_ended(thread_id).await {
            return;
        }
        // Stopped as it was settled: what waits in its queue would take it up again, also after
        // a restart.
        let put_away = error.as_deref() == Some("interrupted")
            && (lock(&self.store).ctx(thread_id)).is_ok_and(|c| c.thread.settled_at.is_some());
        if put_away && let Err(e) = lock(&self.store).park_queue(thread_id) {
            eprintln!("automation: holding the queue: {}", e.message);
        }
        self.send_queued(thread_id).await;
        let (threads, autos) = {
            let st = lock(&self.store);
            (
                st.threads().unwrap_or_default(),
                st.automations().unwrap_or_default(),
            )
        };
        let Some(t) = threads.iter().find(|t| &t.id == thread_id) else {
            return;
        };
        // Its questions are for the user: the parent hears of them with the answers.
        if !lock(&self.store).asks(thread_id) {
            self.report_turn(&threads, t, turn_id, ok, error.as_deref(), more)
                .await;
        }
        // As in `report_turn`: with work in the background, Claude's next reply is the outcome.
        let waits = ok
            && self.claude.has_background(thread_id)
            && lock(&self.store).open_turn(thread_id).is_none();
        if waits {
            let (core, thread, turn) = (self.clone(), thread_id.clone(), turn_id.clone());
            tokio::spawn(async move {
                if core.background_over(&thread, &turn).await {
                    Box::pin(core.run_ended(&thread, &turn, ok, None)).await;
                }
            });
        } else {
            Box::pin(self.run_ended(thread_id, turn_id, ok, error.as_deref())).await;
        }
        for a in autos.into_iter().filter(|a| a.enabled) {
            let Trigger::TurnEnded {
                source,
                children,
                ok: want,
            } = &a.trigger
            else {
                continue;
            };
            if want.is_some_and(|w| w != ok) || !matches_source(&threads, t, source, *children) {
                continue;
            }
            self.run_automation(a, Some(t)).await;
        }
    }

    /// The user declined the questions of `thread`: what waited for that goes now.
    async fn declined(self: &Arc<Self>, thread: &ThreadId) {
        let (due, threads, more) = {
            let mut st = lock(&self.store);
            let due = st.held_report(thread);
            if due.is_some() {
                st.report_to_parent(thread, true, None);
            }
            let threads = st.threads().unwrap_or_default();
            (due, threads, st.more_asked(thread))
        };
        self.go_on(thread).await;
        if let (Some(turn), Some(t)) = (due, threads.iter().find(|t| &t.id == thread)) {
            self.report_turn(&threads, t, &turn, true, None, more).await;
        }
    }

    /// The reports of `ids` that wait for the user's answers.
    pub(crate) fn held_reports(&self, ids: &[ThreadId]) -> Vec<DueReport> {
        let st = lock(&self.store);
        (ids.iter())
            .filter_map(|id| Some((id.clone(), st.held_report(id)?, true)))
            .collect()
    }

    /// The reports of `ids` that wait for a usage limit's reset. Ask before their plan is
    /// dropped.
    pub(crate) fn waiting_reports(&self, ids: &[ThreadId]) -> Vec<DueReport> {
        let st = lock(&self.store);
        (ids.iter())
            .filter_map(|id| Some((id.clone(), st.unreported_wait(id)?, false)))
            .collect()
    }

    /// `gone` were archived or settled or are being deleted: the reports `due` of theirs go to
    /// the parents that stay. Which those are.
    pub(crate) async fn report_left(
        &self,
        gone: &[ThreadId],
        due: Vec<DueReport>,
    ) -> Vec<ThreadId> {
        let mut told = Vec::new();
        for (id, turn, ok) in &due {
            let ok = *ok;
            let threads = lock(&self.store).threads().unwrap_or_default();
            let Some(t) = threads.iter().find(|t| &t.id == id) else {
                continue;
            };
            let parent = t.parent_id.as_ref().filter(|p| !gone.contains(p));
            if parent.is_some() {
                lock(&self.store).report_to_parent(id, ok, None);
            }
            match self.hears(&threads, t).filter(|(p, _)| !gone.contains(p)) {
                Some((parent, owed)) => {
                    self.report(&parent, t, turn, (ok, None), owed, false).await;
                    told.push(parent);
                }
                None => {
                    lock(&self.store).claim_report(turn);
                }
            }
        }
        told
    }

    /// The parent whose agent gets the reports of `t`, and whether it is owed them. A parent gets
    /// them whatever its switch says if it asked (`Store::owe_reply`) or is told to hand work on.
    fn hears(&self, threads: &[Thread], t: &Thread) -> Option<(ThreadId, bool)> {
        let (Some(pid), Some(ThreadOrigin::Spawn | ThreadOrigin::Agent)) = (&t.parent_id, t.origin)
        else {
            return None;
        };
        let parent = threads.iter().find(|p| &p.id == pid)?;
        let st = lock(&self.store);
        let owed = crate::mcp::delegate_rule(&st, pid).is_some() || st.owes_reply(&t.id);
        (owed || parent.auto_continue).then(|| (pid.clone(), owed))
    }

    /// The reports a restart kept from their parents.
    async fn report_due(self: &Arc<Self>) {
        let (due, threads) = {
            let st = lock(&self.store);
            (
                st.reports_due().unwrap_or_default(),
                st.threads().unwrap_or_default(),
            )
        };
        for (id, turn, ok) in due {
            // Cancelled, it is told then; with questions, once the user has dealt with them.
            let waits = {
                let st = lock(&self.store);
                st.resume_planned(&id) || st.asks(&id)
            };
            if waits {
                continue;
            }
            if let Some(t) = threads.iter().find(|t| t.id == id) {
                self.report_turn(&threads, t, &turn, ok, None, false).await;
            }
        }
    }

    /// Report `turn` of `t` to its parent, if that one is to have it.
    async fn report_turn(
        self: &Arc<Self>,
        threads: &[Thread],
        t: &Thread,
        turn_id: &TurnId,
        ok: bool,
        error: Option<&str>,
        more: bool,
    ) {
        let thread_id = &t.id;
        // Stopped, and settled with its parent: a report would take that one up again.
        if !ok && settled_with_parent(threads, t) {
            lock(&self.store).claim_report(turn_id);
            return;
        }
        // Auto-continue: the parent gets the child's report as a prompt, unless it is already
        // blocked in `wait_thread` on it (it gets the reply there).
        if let Some((pid, owed)) = self.hears(threads, t) {
            // Claude replies again once its background work is done: that reply is the report.
            // Not with another turn open already (a queued prompt): that one has its own report.
            let error = error.map(str::to_owned);
            if ok
                && self.claude.has_background(thread_id)
                && lock(&self.store).open_turn(thread_id).is_none()
            {
                let (core, t, turn) = (self.clone(), t.clone(), turn_id.clone());
                tokio::spawn(async move {
                    let over = core.background_over(&t.id, &turn).await;
                    // Settled meanwhile, with no dialog for what was only in the background.
                    let now = lock(&core.store).threads().unwrap_or_default();
                    let put_away = now
                        .iter()
                        .any(|n| n.id == t.id && settled_with_parent(&now, n));
                    if over && !put_away {
                        core.report(&pid, &t, &turn, (ok, None), owed, more).await;
                    } else {
                        // A later turn reports instead.
                        lock(&core.store).claim_report(&turn);
                    }
                });
            } else {
                self.report(&pid, t, turn_id, (ok, error.as_deref()), owed, more)
                    .await;
            }
        } else {
            lock(&self.store).claim_report(turn_id);
        }
    }

    /// Wait until `thread`, after `turn`, has nothing in the background any more, or has had it
    /// for too long. False once it has another turn, whose end reports instead.
    async fn background_over(&self, thread: &ThreadId, turn: &TurnId) -> bool {
        let until = tokio::time::Instant::now() + self.timeouts.report_hold;
        let mut quiet = 0;
        loop {
            tokio::time::sleep(HELD_POLL).await;
            {
                let st = lock(&self.store);
                if st.open_turn(thread).is_some()
                    || st.last_finished_turn(thread).as_ref() != Some(turn)
                {
                    return false;
                }
            }
            quiet = if self.claude.busy(thread) {
                0
            } else {
                quiet + 1
            };
            if quiet >= HELD_QUIET || tokio::time::Instant::now() >= until {
                return true;
            }
        }
    }

    /// Prompt `parent` with the reply of `child`'s `turn`, unless it has it from `wait_thread`.
    async fn report(
        &self,
        parent: &ThreadId,
        child: &Thread,
        turn: &TurnId,
        (ok, error): (bool, Option<&str>),
        owed: bool,
        more: bool,
    ) {
        {
            let st = lock(&self.store);
            // A stopping server leaves it due, for the next start.
            if *self.auto.stop.borrow() || !st.claim_report(turn) {
                return;
            }
            // Before it is sent: the parent's agent may ask for more at once.
            if !more && !st.more_asked(&child.id) {
                st.reply_paid(&child.id);
            }
        }
        if self.auto.waited_on(&self.waiter(parent), &child.id, turn) {
            return;
        }
        let why = (!ok)
            .then(|| lock(&self.store).why_stopped(&child.id, error))
            .flatten();
        let (reply, files, shown, answers) = {
            let st = lock(&self.store);
            let reply = st.last_reply_message(&child.id);
            let (answers, asked_in) = st.answers_for(&child.id, turn);
            // It works on the document that it showed as it asked.
            let shown = std::iter::once(turn).chain(asked_in.iter().rev());
            let shown = shown.filter_map(|t| st.document(t)).next();
            (reply, st.files_said(turn), shown, answers)
        };
        let clipped = reply.map(|m| crate::mcp::clip_message(&m, REPORT_MAX) + &files_line(files));
        let text = ChildReport {
            title: &child.title,
            id: &child.id.0,
            ok,
            reply: clipped.as_deref(),
            document: shown.as_ref().and_then(named),
            answers: answers.as_deref(),
            why: why.as_deref(),
        }
        .to_string();
        if let Err(e) = self.deliver_as_is(parent, text).await {
            eprintln!("auto-continue: {}", e.message);
            // Nothing else would tell the user that the report is gone.
            if owed {
                let note = format!(
                    "The report of child thread \u{201c}{}\u{201d} ({}) was not delivered: {}",
                    child.title.split_whitespace().collect::<Vec<_>>().join(" "),
                    child.id.0,
                    e.message
                );
                if let Err(e) = lock(&self.store).note(parent, note) {
                    eprintln!("auto-continue: {}", e.message);
                }
            }
        }
    }

    async fn needs_approval(&self, thread_id: &ThreadId) {
        let (threads, autos) = {
            let st = lock(&self.store);
            (
                st.threads().unwrap_or_default(),
                st.automations().unwrap_or_default(),
            )
        };
        let Some(t) = threads.iter().find(|t| &t.id == thread_id) else {
            return;
        };
        for a in autos.into_iter().filter(|a| a.enabled) {
            if let Trigger::NeedsApproval { source, children } = &a.trigger
                && matches_source(&threads, t, source, *children)
            {
                self.run_automation(a, Some(t)).await;
            }
        }
    }

    async fn tick(&self) {
        let now = now_ms();
        if let Err(e) = lock(&self.store).prune_events() {
            eprintln!("pruning events: {}", e.message);
        }
        let archived = lock(&self.store).auto_archive(now);
        match archived {
            Ok(0) => {}
            Ok(_) => self.end_archived_sessions().await,
            Err(e) => eprintln!("auto-archive: {}", e.message),
        }
        self.resume_due().await;
        let due: Vec<Automation> = lock(&self.store)
            .automations()
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a.enabled && a.next_run.is_some_and(|n| n <= now))
            .collect();
        self.code.drop_unused(crate::code::IDLE);
        self.end_idle_agents(now).await;
        self.shared
            .end_unused(now - UNUSED_TOOLS.as_millis() as i64);
        for a in due {
            self.run_automation(a, None).await;
        }
    }
}

impl Core {
    /// The limits in force: the one place they are read from.
    fn idle_limits(&self) -> IdleLimits {
        lock(&self.store).idle_limits()
    }

    /// Stop the agents that have been idle too long for their thread, then those over the cap.
    async fn end_idle_agents(&self, now: i64) {
        let limits = self.idle_limits();
        let threads = lock(&self.store).threads().unwrap_or_default();
        let threads: HashMap<&ThreadId, &Thread> = threads.iter().map(|t| (&t.id, t)).collect();
        let before =
            |id: Option<&ThreadId>| limits.before(id.and_then(|id| threads.get(id).copied()), now);
        self.end_unused(&before).await;
        let over = limits.over_cap(self.idle_agents().await);
        if !over.is_empty() {
            // The adapters look again: one may have been taken into use meanwhile.
            let now = crate::store::now_ms();
            let before = |id: Option<&ThreadId>| match id {
                Some(id) if over.contains(id) => now,
                _ => i64::MIN,
            };
            self.end_unused(&before).await;
        }
    }
}

/// `shown` as a report names it, on one line.
fn named(shown: &ShownPlace) -> Option<Document<'_>> {
    match shown {
        ShownPlace::File { path, .. } => {
            (!path.contains(['\n', '\r'])).then_some(Document::File(path))
        }
        ShownPlace::Page(n) => Some(Document::Page(*n)),
        _ => None,
    }
}

/// Whether `t` and the thread above it are both settled.
fn settled_with_parent(threads: &[Thread], t: &Thread) -> bool {
    let parent = |p: &Thread| Some(&p.id) == t.parent_id.as_ref() && p.settled_at.is_some();
    t.settled_at.is_some() && threads.iter().any(parent)
}

fn matches_source(threads: &[Thread], t: &Thread, source: &ThreadId, children: bool) -> bool {
    for x in crate::limits::upward(threads, t) {
        if &x.id == source {
            return true;
        }
        // What the user asks aside is no work of the thread, and no agent's to hear of.
        if !children || x.origin == Some(ThreadOrigin::Side) {
            return false;
        }
    }
    false
}

/// No sign of life from a working thread's harness for this long (no text, tool or approval
/// in flight) gets a note on the thread.
const STALL: Duration = Duration::from_secs(120);

/// Activity of the threads with a turn running, for the stall note.
#[derive(Default)]
struct Stalls(HashMap<ThreadId, Live>);

struct Live {
    last: tokio::time::Instant,
    /// Tool calls and approvals in flight, by id: waiting on those is not a stall.
    open: HashSet<String>,
    warned: bool,
}

impl Stalls {
    fn on_event(&mut self, e: &Event, now: tokio::time::Instant) {
        // What came to be in flight (true) or ended.
        let (id, call): (&ThreadId, Option<(&str, bool)>) = match e {
            Event::TurnStarted { thread_id, .. } => {
                self.0.insert(
                    thread_id.clone(),
                    Live {
                        last: now,
                        open: HashSet::new(),
                        warned: false,
                    },
                );
                return;
            }
            Event::TurnCompleted { thread_id, .. } => {
                self.0.remove(thread_id);
                return;
            }
            Event::ToolCallStarted {
                thread_id, call_id, ..
            } => (thread_id, Some((call_id, true))),
            Event::ToolCallFinished {
                thread_id, call_id, ..
            } => (thread_id, Some((call_id, false))),
            Event::ApprovalRequested {
                thread_id,
                approval_id,
                ..
            } => (thread_id, Some((&approval_id.0, true))),
            Event::ApprovalResolved {
                thread_id,
                approval_id,
                ..
            } => (thread_id, Some((&approval_id.0, false))),
            // Its harness waits for a usage limit to reset, and is quiet until then.
            Event::LimitStopChanged { thread_id, stop } => (
                thread_id,
                Some(("limit", stop.as_ref().is_some_and(|s| s.held))),
            ),
            Event::MessageAppended { thread_id, .. } | Event::PlanUpdated { thread_id, .. } => {
                (thread_id, None)
            }
            _ => return,
        };
        self.touch(id, call, now);
    }

    fn touch(&mut self, id: &ThreadId, call: Option<(&str, bool)>, now: tokio::time::Instant) {
        if let Some(l) = self.0.get_mut(id) {
            l.last = now;
            match call {
                Some((call, true)) => {
                    l.open.insert(call.to_owned());
                }
                Some((call, false)) => {
                    l.open.remove(call);
                }
                None => {}
            }
        }
    }

    /// Threads that just went quiet for `STALL`; each is reported once per turn.
    fn due(&mut self, now: tokio::time::Instant) -> Vec<ThreadId> {
        self.0
            .iter_mut()
            .filter(|(_, l)| !l.warned && l.open.is_empty() && now.duration_since(l.last) >= STALL)
            .map(|(id, l)| {
                l.warned = true;
                id.clone()
            })
            .collect()
    }
}

impl Core {
    fn warn_stalled(&self, thread: &ThreadId) {
        if self.claude.has_agents(thread) {
            return;
        }
        let mut st = lock(&self.store);
        let Ok(ctx) = st.ctx(thread) else { return };
        let name = provider_name(ctx.thread.provider);
        let text = format!(
            "No response from {name} for {} minutes. It may be stuck: press Stop, then send \
             again. If this keeps happening, check {name}'s own logs.",
            STALL.as_secs() / 60,
        );
        if let Err(e) = st.note(thread, text) {
            eprintln!("stall note: {}", e.message);
        }
    }
}

/// The runner: reacts to turn ends and approvals, runs scheduled automations, and notes
/// threads whose harness has gone quiet.
pub async fn run(core: Arc<Core>) {
    let (mut rx, mut eph, ends) = {
        let mut st = lock(&core.store);
        (st.subscribe(), st.subscribe_ephemeral(), st.take_ends())
    };
    let Some(mut ends) = ends else { return };
    let mut stop = core.auto.stop.subscribe();
    let mut tick = tokio::time::interval(core.timeouts.tick);
    let mut stalls = Stalls::default();
    // Handlers can wait on a prompt's before-snapshot; run them beside the loop, so it keeps
    // reading events (a lagging receiver drops turn ends). One tick at a time.
    let ticking = Arc::new(std::sync::atomic::AtomicBool::new(false));
    tokio::spawn({
        let core = core.clone();
        async move {
            if let Err(e) = lock(&core.store).prune_automation_rows() {
                eprintln!("automation: dropping old rows: {}", e.message);
            }
            core.resync().await;
            core.report_due().await;
        }
    });
    loop {
        tokio::select! {
            _ = stop.changed() => return,
            _ = tick.tick() => {
                if !ticking.swap(true, std::sync::atomic::Ordering::AcqRel) {
                    let (core, ticking) = (core.clone(), ticking.clone());
                    tokio::spawn(async move {
                        core.tick().await;
                        ticking.store(false, std::sync::atomic::Ordering::Release);
                    });
                }
                for id in stalls.due(tokio::time::Instant::now()) {
                    core.warn_stalled(&id);
                }
            }
            ev = eph.recv() => match ev {
                Ok(
                    EphemeralEvent::TextDelta { thread_id, .. }
                    | EphemeralEvent::ReasoningDelta { thread_id, .. },
                ) => {
                    stalls.touch(&thread_id, None, tokio::time::Instant::now());
                }
                Ok(_) | Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
            Some(e) = ends.recv() => {
                let core = core.clone();
                match e {
                    Event::TurnCompleted { thread_id, turn_id, ok, error, .. } => {
                        core.terminals.runs.withdraw(&thread_id);
                        core.scripts.turn_ended(&thread_id, &turn_id);
                        core.shared.withdraw(&thread_id);
                        tokio::spawn(async move { core.turn_ended(&thread_id, &turn_id, ok, error).await });
                    }
                    Event::ApprovalRequested { thread_id, .. } => {
                        tokio::spawn(async move { core.needs_approval(&thread_id).await });
                    }
                    Event::ApprovalResolved { thread_id, .. } => {
                        tokio::spawn(async move { core.declined(&thread_id).await });
                    }
                    _ => {}
                }
            }
            // Only the stall note reads these, so a missed one does no harm.
            ev = rx.recv() => match ev {
                Ok((_, e)) => stalls.on_event(&e, tokio::time::Instant::now()),
                Err(RecvError::Lagged(_)) => {}
                Err(RecvError::Closed) => return,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Timelike as _;
    use chrono::{FixedOffset, offset::LocalResult};

    #[test]
    fn children_are_not_side_chats_nor_what_is_below_them() {
        let threads = crate::limits::tests::family();
        let hits = |id: &str, source: &str, children| {
            let t = threads.iter().find(|t| t.id.0 == id).unwrap();
            matches_source(&threads, t, &ThreadId(source.into()), children)
        };
        assert!(hits("parent", "parent", false) && !hits("child", "parent", false));
        assert!(hits("child", "parent", true) && hits("grandchild", "parent", true));
        assert!(!hits("side", "parent", true));
        assert!(!hits("side-fork", "parent", true) && !hits("side-of-child", "parent", true));
        assert!(hits("side-fork", "side-fork", false));
    }

    #[test]
    fn a_thread_keeps_its_idle_agent_as_long_as_its_place_says() {
        let limits = IdleLimits::default();
        let threads = crate::limits::tests::family();
        let mut t = threads.iter().find(|t| t.id.0 == "child").unwrap().clone();
        let now = 10_000_000;
        let stays = |t: Option<&Thread>| now - limits.before(t, now);
        assert_eq!(stays(Some(&t)), 5 * 60_000);
        t.settled_at = Some(1);
        assert_eq!(stays(Some(&t)), 0);
        (t.settled_at, t.parent_id) = (None, None);
        assert_eq!(stays(Some(&t)), 15 * 60_000);
        assert_eq!(stays(None), 15 * 60_000);
    }

    #[test]
    fn over_the_cap_the_least_recently_used_go() {
        let limits = IdleLimits::default();
        let idle = |used: &[i64]| {
            let id = |u: &i64| (ThreadId(u.to_string()), *u);
            used.iter().map(id).collect::<Vec<_>>()
        };
        assert!(limits.over_cap(idle(&[4, 3, 2, 1])).is_empty());
        let over = limits.over_cap(idle(&[5, 1, 6, 3, 2, 4]));
        let ids = ["1", "2"].map(|id| ThreadId(id.into()));
        assert_eq!(over, HashSet::from(ids));
    }

    #[test]
    fn every_adds_minutes() {
        assert_eq!(
            next_run(&Trigger::Every { minutes: 5 }, 1_000),
            Some(301_000)
        );
    }

    /// Its clock goes from 2:00 to 3:00 on 29 March 2026, at 1:00 UTC.
    #[derive(Debug, Clone)]
    struct Spring;

    impl Spring {
        const FROM: &str = "2026-03-29T02:00:00";

        fn offset(local: chrono::NaiveDateTime) -> FixedOffset {
            let summer = local >= Self::FROM.parse::<chrono::NaiveDateTime>().unwrap();
            FixedOffset::east_opt(if summer { 7200 } else { 3600 }).unwrap()
        }
    }

    impl TimeZone for Spring {
        type Offset = FixedOffset;

        fn from_offset(_: &FixedOffset) -> Self {
            Spring
        }

        fn offset_from_local_date(&self, date: &chrono::NaiveDate) -> LocalResult<FixedOffset> {
            self.offset_from_local_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_local_datetime(
            &self,
            local: &chrono::NaiveDateTime,
        ) -> LocalResult<FixedOffset> {
            let from: chrono::NaiveDateTime = Self::FROM.parse().unwrap();
            if *local >= from && *local < from + chrono::TimeDelta::hours(1) {
                return LocalResult::None;
            }
            LocalResult::Single(Self::offset(*local))
        }

        fn offset_from_utc_date(&self, date: &chrono::NaiveDate) -> FixedOffset {
            self.offset_from_utc_datetime(&date.and_time(NaiveTime::MIN))
        }

        fn offset_from_utc_datetime(&self, utc: &chrono::NaiveDateTime) -> FixedOffset {
            Self::offset(*utc + chrono::TimeDelta::hours(1))
        }
    }

    #[test]
    fn a_time_that_spring_skips_runs_as_the_gap_ends() {
        let ms = |utc: &str| {
            let utc: chrono::NaiveDateTime = utc.parse().unwrap();
            utc.and_utc().timestamp_millis()
        };
        let daily = |days| Trigger::Daily { minute: 150, days };
        // From the day before: 2:30 is not there, 3:00 summer time is 1:00 UTC.
        let next = next_run_in(&Spring, &daily(0), ms("2026-03-28T12:00:00"));
        assert_eq!(next, Some(ms("2026-03-29T01:00:00")));
        // Weekly on Sundays.
        let next = next_run_in(&Spring, &daily(1 << 6), ms("2026-03-23T12:00:00"));
        assert_eq!(next, Some(ms("2026-03-29T01:00:00")));
        // And the day after at its own time again.
        let next = next_run_in(&Spring, &daily(0), ms("2026-03-29T01:00:00"));
        assert_eq!(next, Some(ms("2026-03-30T00:30:00")));
    }

    #[test]
    fn daily_is_later_today_or_on_an_allowed_day() {
        let now = Local::now();
        let ms = now.timestamp_millis();
        let minute = (now.hour() * 60 + now.minute()) as u16;
        // A minute already past today: tomorrow at the earliest.
        let t = next_run(&Trigger::Daily { minute, days: 0 }, ms).unwrap();
        assert!(t > ms && t - ms <= 86_400_000 + 3_600_000);
        // Only on today's weekday: a week later.
        let today = 1u8 << now.weekday().num_days_from_monday();
        let t = next_run(
            &Trigger::Daily {
                minute,
                days: today,
            },
            ms,
        )
        .unwrap();
        assert!(t - ms > 6 * 86_400_000);
    }
}

#[cfg(test)]
mod stall_tests {
    use super::*;
    use bunshn_protocol::TurnId;

    #[test]
    fn quiet_turns_are_noted_once_but_not_while_a_tool_runs() {
        let t = ThreadId("t".into());
        let start = tokio::time::Instant::now();
        let mut s = Stalls::default();
        s.on_event(
            &Event::TurnStarted {
                thread_id: t.clone(),
                turn_id: TurnId("u".into()),
            },
            start,
        );
        assert!(s.due(start + STALL / 2).is_empty());
        assert_eq!(s.due(start + STALL), vec![t.clone()]);
        assert!(s.due(start + STALL * 3).is_empty(), "once per turn");

        // A tool in flight (a long command, wait_thread) is not a stall.
        s.on_event(
            &Event::TurnStarted {
                thread_id: t.clone(),
                turn_id: TurnId("v".into()),
            },
            start,
        );
        s.touch(&t, Some(("c", true)), start);
        assert!(s.due(start + STALL * 3).is_empty());
        s.touch(&t, Some(("c", false)), start + STALL * 3);
        assert_eq!(s.due(start + STALL * 4), vec![t.clone()]);
    }

    #[test]
    fn the_end_of_a_call_of_an_earlier_turn_changes_nothing() {
        let thread_id = ThreadId("t".into());
        let start = tokio::time::Instant::now();
        let mut s = Stalls::default();
        for e in [
            Event::TurnStarted {
                thread_id: thread_id.clone(),
                turn_id: TurnId("u".into()),
            },
            Event::ToolCallStarted {
                thread_id: thread_id.clone(),
                call_id: "c".into(),
                name: "Bash".into(),
                input_summary: String::new(),
                input_json: String::new(),
            },
            Event::ToolCallFinished {
                thread_id: thread_id.clone(),
                call_id: "a helper of before".into(),
                ok: true,
                output_excerpt: String::new(),
            },
        ] {
            s.on_event(&e, start);
        }
        assert!(s.due(start + STALL * 3).is_empty());
    }
}
