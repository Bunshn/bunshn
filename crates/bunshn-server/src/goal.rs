//! Goals: a thread works in rounds until its harness's own check says that the goal is met. All
//! rounds are one turn. Claude (`claude.rs`) and Codex (`codex.rs`) loop by themselves; what is
//! here counts, and says when they must stop.
//!
//! Spending while nobody looks, so:
//! - Only a user's request starts a goal or raises its cap. `/goal` in a prompt that anybody else
//!   sends is no command (`Core::start_prompt`).
//! - Every round begins in [`Store::goal_next`] or [`Store::goal_begins`], and nowhere else. Both
//!   ask [`Held::full`].
//! - When the turn ends, however it ends, the goal no longer works ([`turn_over`], in the same
//!   transaction). Nothing goes on by itself but after a usage limit, where the user planned that.

use bunshn_client::goals::{Word, minutes, money, round_ms, rounds, stops_at, time, worked_ms};
use bunshn_protocol::{
    Event, GOAL_NOTE, Goal, GoalCap, GoalRound, GoalStatus, PermissionMode, ProtoError, Provider,
    Response, Role, ThreadId, ThreadOrigin, ThreadStatus, Usage,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{
    Core, IfRestarting,
    store::{SeqEvent, Store, ThreadCtx, append, bad, internal, lock, now_ms, record},
};

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS goals(thread_id TEXT PRIMARY KEY, state TEXT NOT NULL);
CREATE TABLE IF NOT EXISTS goal_armed(thread_id TEXT PRIMARY KEY);";

/// Characters of a goal; Claude takes no more.
const TEXT_MAX: usize = 4000;
/// Characters of a reason.
const REASON_MAX: usize = 300;
/// The highest cap that can be set.
const CAP_MAX: GoalCap = GoalCap {
    rounds: 200,
    cents: 100_000,
    tokens: 1_000_000_000,
};
/// So many rounds in a row with one reason, or without a tool call, are enough.
const SAME: usize = 3;
/// Said of a goal that the agent set itself.
pub const FOREIGN: &str =
    "The agent set itself a goal, which would go on without a cap. Bunshn stopped it.";
/// `/goal` takes nothing along but the goal.
pub const NO_TALK: &str =
    "Claude does not have this conversation yet: send a message, then start the goal";
/// What the agent is sent when it goes on with a goal.
const AGAIN: &str = "[Bunshn] Go on with the goal.";

/// A goal as it is stored.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Held {
    goal: Goal,
    /// What the turns that ended cost, with those of the sub-threads (US dollars).
    usd: f64,
    /// What the running turn has cost so far, as its harness says.
    live: f64,
    /// Why the running turn is about to end.
    ending: Option<GoalStatus>,
    /// Its text or cap was changed: go on once the running turn has ended.
    again: bool,
    /// The running round used a tool.
    tools: bool,
    /// Rounds in a row that did not.
    idle: usize,
    /// How many rounds there were when it last went on.
    since: usize,
}

/// What a harness needs to know of a goal it is to work on, with what is left of the cap.
#[derive(Debug, Clone, PartialEq)]
pub struct GoalRun {
    pub text: String,
    /// At least 1.
    pub rounds: u32,
    pub usd: f64,
    pub tokens: u64,
    first: bool,
}

impl GoalRun {
    /// The prompt that has `p` work on it.
    pub fn prompt(&self, p: Provider) -> String {
        match p {
            Provider::ClaudeCode => format!("/goal {}", self.text),
            _ if self.first => self.text.clone(),
            _ => format!("Go on with this goal: {}", self.text),
        }
    }
}

impl Held {
    fn new(thread: &ThreadId, text: String, cap: GoalCap) -> Self {
        let goal = Goal {
            thread_id: thread.clone(),
            text,
            status: GoalStatus::Paused,
            cap,
            rounds: Vec::new(),
            cents: 0,
            tokens: 0,
        };
        Self {
            goal,
            usd: 0.0,
            live: 0.0,
            ending: None,
            again: false,
            tools: false,
            idle: 0,
            since: 0,
        }
    }

    fn working(&self) -> bool {
        self.goal.status == GoalStatus::Working
    }

    /// The cap's money or tokens are used up.
    fn spent(&self) -> bool {
        self.usd + self.live >= f64::from(self.goal.cap.cents) / 100.0
            || self.goal.tokens >= self.goal.cap.tokens
    }

    /// No other round may begin.
    fn full(&self) -> bool {
        self.goal.rounds.len() >= self.goal.cap.rounds as usize || self.spent()
    }

    /// The last rounds got nowhere: one reason again and again, or no tool call.
    fn stuck(&self) -> bool {
        let rounds = &self.goal.rounds[self.since.min(self.goal.rounds.len())..];
        let same = rounds.last_chunk::<SAME>().is_some_and(|last| {
            let reason = &last[0].reason;
            !reason.is_empty() && last.iter().all(|r| &r.reason == reason)
        });
        same || self.idle >= SAME
    }

    fn open_round(&mut self, now: i64) {
        self.tools = false;
        self.goal.rounds.push(GoalRound {
            number: self.goal.rounds.len() as u32 + 1,
            started_at: now,
            ended_at: None,
            tokens: 0,
            reason: String::new(),
        });
    }

    fn count(&mut self) {
        let cents = ((self.usd + self.live) * 100.0).round();
        self.goal.cents = cents.clamp(0.0, f64::from(u32::MAX)) as u32;
    }

    /// "Paused at $10, after 9 rounds and 52m." Nothing for what the thread shows anyway.
    fn last_words(&self, p: Provider, now: i64) -> Option<String> {
        let g = &self.goal;
        let after = format!(
            "after {} and {}",
            rounds(g.rounds.len()),
            minutes(worked_ms(g, now))
        );
        let cost = match g.cents {
            0 => String::new(),
            c => format!(", {}", money(c)),
        };
        Some(match g.status {
            GoalStatus::Met => format!("Goal met {after}{cost}."),
            GoalStatus::Unmet => format!("The goal cannot be met, {after}{cost}."),
            GoalStatus::Ended => format!("The goal is over, {after}{cost}."),
            GoalStatus::Capped if self.spent() => {
                format!("Paused at {}, {after}.", stops_at(&g.cap, p))
            }
            GoalStatus::Capped => format!("Paused {after}."),
            GoalStatus::Stuck if self.idle >= SAME => {
                format!("Paused: {SAME} rounds without a tool call, {after}{cost}.")
            }
            GoalStatus::Stuck => format!("Paused: the same reason {SAME} times, {after}{cost}."),
            _ => return None,
        })
    }
}

fn find(db: &Connection, id: &ThreadId) -> Result<Option<Held>, ProtoError> {
    let text: Option<String> = db
        .prepare_cached("SELECT state FROM goals WHERE thread_id = ?1")
        .and_then(|mut q| q.query_row([&id.0], |r| r.get(0)).optional())
        .map_err(internal)?;
    text.map(|t| serde_json::from_str(&t).map_err(internal))
        .transpose()
}

fn write(tx: &Transaction<'_>, h: &Held) -> Result<(), ProtoError> {
    let state = serde_json::to_string(h).map_err(internal)?;
    tx.prepare_cached(
        "INSERT INTO goals(thread_id, state) VALUES (?1, ?2)
         ON CONFLICT(thread_id) DO UPDATE SET state = ?2",
    )
    .and_then(|mut q| q.execute(params![h.goal.thread_id.0, state]))
    .map(|_| ())
    .map_err(internal)
}

/// Store `h` and tell all of it.
fn put(tx: &Transaction<'_>, events: &mut Vec<SeqEvent>, h: &Held) -> Result<(), ProtoError> {
    write(tx, h)?;
    let changed = Event::GoalChanged {
        thread_id: h.goal.thread_id.clone(),
        goal: Some(h.goal.clone()),
    };
    append(tx, events, changed)
}

/// Store `h` and tell only of its last round.
fn put_round(tx: &Transaction<'_>, events: &mut Vec<SeqEvent>, h: &Held) -> Result<(), ProtoError> {
    write(tx, h)?;
    let Some(round) = h.goal.rounds.last().cloned() else {
        return Ok(());
    };
    let changed = Event::GoalRound {
        thread_id: h.goal.thread_id.clone(),
        round,
        cents: h.goal.cents,
        tokens: h.goal.tokens,
    };
    append(tx, events, changed)
}

fn say(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    text: String,
) -> Result<(), ProtoError> {
    let note = Event::MessageAppended {
        thread_id: thread.clone(),
        role: Role::System,
        text,
        message_id: Some(GOAL_NOTE.to_owned()),
    };
    record(tx, events, note)
}

/// The running round is over, and `reason` is why that was not enough.
fn close_round(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    h: &mut Held,
    reason: &str,
    now: i64,
) -> Result<(), ProtoError> {
    let tools = h.tools;
    let Some(r) = h.goal.rounds.last_mut().filter(|r| r.ended_at.is_none()) else {
        return Ok(());
    };
    r.ended_at = Some(now);
    r.reason = bunshn_client::words::visible(reason)
        .chars()
        .take(REASON_MAX)
        .collect();
    let mut line = format!("Round {} \u{b7} {}", r.number, time(round_ms(r, now)));
    if !r.reason.is_empty() {
        line += &format!(" \u{b7} Not yet: {}", r.reason);
    }
    h.idle = if tools { 0 } else { h.idle + 1 };
    put_round(tx, events, h)?;
    let thread = h.goal.thread_id.clone();
    say(tx, events, &thread, line)
}

/// The turn of `thread` ended (`Store::finish_turn`): whatever happened, its goal works no more.
/// The threads above count what it cost.
pub fn turn_over(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    end: &[Event],
    usage: Option<&Usage>,
) -> Result<(), ProtoError> {
    charge_above(tx, events, thread, usage)?;
    let Some(mut h) = find(tx, thread)? else {
        return Ok(());
    };
    if !h.working() {
        return Ok(());
    }
    let now = now_ms();
    let limited = |e: &Event| matches!(e, Event::LimitStopChanged { stop: Some(_), .. });
    let (ok, stopped) = end
        .iter()
        .find_map(|e| match e {
            Event::TurnCompleted { ok, error, .. } => {
                Some((*ok, error.as_deref() == Some("interrupted")))
            }
            _ => None,
        })
        .unwrap_or_default();
    // A process that was killed did not say what its last turn cost in all.
    h.usd += usage.map_or(0.0, |u| u.cost_usd).max(h.live);
    h.live = 0.0;
    h.count();
    h.goal.status = match h.ending.take() {
        Some(s) => s,
        None if end.iter().any(limited) => GoalStatus::Limited,
        None if stopped => GoalStatus::Paused,
        None if !ok => GoalStatus::Failed,
        None => GoalStatus::Ended,
    };
    if let Some(r) = h.goal.rounds.last_mut() {
        r.ended_at.get_or_insert(now);
    }
    put(tx, events, &h)?;
    let provider = tx
        .query_row(
            "SELECT provider FROM threads WHERE id = ?1",
            [&thread.0],
            |r| r.get(0),
        )
        .map(crate::store::provider_from_i)
        .map_err(internal)?;
    match h.last_words(provider, now) {
        Some(line) => say(tx, events, thread, line),
        None => Ok(()),
    }
}

/// The goals of the threads above `thread` count what its turn used. A fork and a side chat are
/// the user's, not the agent's.
fn charge_above(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    usage: Option<&Usage>,
) -> Result<(), ProtoError> {
    let Some(u) = usage else { return Ok(()) };
    let above = above(tx, thread).map_err(internal)?;
    for id in above {
        let Some(mut h) = find(tx, &id)?.filter(|h| h.goal.status.open()) else {
            continue;
        };
        if u.cost_usd > 0.0 {
            h.usd += u.cost_usd;
        } else {
            h.goal.tokens += u.input_tokens + u.output_tokens;
        }
        h.count();
        put_round(tx, events, &h)?;
    }
    Ok(())
}

fn above(db: &Connection, thread: &ThreadId) -> rusqlite::Result<Vec<ThreadId>> {
    // `UNION` drops what was there already, so it ends.
    db.prepare_cached(
        "WITH RECURSIVE up(id) AS (
            SELECT parent_id FROM threads WHERE id = ?1 AND parent_id IS NOT NULL
                AND origin IS NOT ?2 AND origin IS NOT ?3
            UNION SELECT t.parent_id FROM threads t JOIN up ON t.id = up.id
                WHERE t.parent_id IS NOT NULL AND t.origin IS NOT ?2 AND t.origin IS NOT ?3)
         SELECT id FROM up",
    )?
    .query_map(
        params![
            thread.0,
            crate::store::origin_to_i(ThreadOrigin::Fork),
            crate::store::origin_to_i(ThreadOrigin::Side)
        ],
        |r| r.get(0).map(ThreadId),
    )?
    .collect()
}

/// The thread has no goal any more.
pub fn clear(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
) -> Result<(), ProtoError> {
    let gone = tx
        .execute("DELETE FROM goals WHERE thread_id = ?1", [&thread.0])
        .map_err(internal)?;
    if gone == 0 {
        return Ok(());
    }
    let changed = Event::GoalChanged {
        thread_id: thread.clone(),
        goal: None,
    };
    append(tx, events, changed)
}

/// The turns that worked on goals ended with the last server; no goal goes on by itself.
pub fn recover(tx: &Transaction<'_>, events: &mut Vec<SeqEvent>) -> Result<(), ProtoError> {
    for mut h in all(tx)?.into_iter().filter(Held::working) {
        h.goal.status = GoalStatus::Failed;
        (h.usd, h.live) = (h.usd + h.live, 0.0);
        (h.ending, h.again) = (None, false);
        let now = now_ms();
        if let Some(r) = h.goal.rounds.last_mut() {
            r.ended_at.get_or_insert(now);
        }
        put(tx, events, &h)?;
    }
    Ok(())
}

fn all(db: &Connection) -> Result<Vec<Held>, ProtoError> {
    let texts: Vec<String> = db
        .prepare("SELECT state FROM goals ORDER BY rowid")
        .and_then(|mut q| q.query_map([], |r| r.get(0))?.collect())
        .map_err(internal)?;
    texts
        .iter()
        .map(|t| serde_json::from_str(t).map_err(internal))
        .collect()
}

fn check_cap(cap: &GoalCap) -> Result<(), ProtoError> {
    let within = |n: u64, max: u64| (1..=max).contains(&n);
    let fits = within(cap.rounds.into(), CAP_MAX.rounds.into())
        && within(cap.cents.into(), CAP_MAX.cents.into())
        && within(cap.tokens, CAP_MAX.tokens);
    match fits {
        true => Ok(()),
        false => Err(bad(format!(
            "a goal stops after 1 to {} rounds, {} at most and {} tokens at most",
            CAP_MAX.rounds,
            money(CAP_MAX.cents),
            bunshn_client::words::tokens(CAP_MAX.tokens)
        ))),
    }
}

/// Whether the thread can work on a goal at all.
fn can(ctx: &ThreadCtx) -> Result<(), ProtoError> {
    let t = &ctx.thread;
    if !matches!(t.provider, Provider::ClaudeCode | Provider::Codex) {
        return Err(bad("goals work with Claude Code and Codex"));
    }
    if t.origin == Some(ThreadOrigin::Side) {
        return Err(bad("a side chat has no goal of its own"));
    }
    if t.permission_mode == PermissionMode::Plan {
        return Err(bad(
            "plan mode changes nothing, so no goal can be met in it",
        ));
    }
    Ok(())
}

impl Store {
    pub fn goal(&self, thread: &ThreadId) -> Option<Goal> {
        find(self.db(), thread).ok().flatten().map(|h| h.goal)
    }

    pub fn goals(&self) -> Result<Vec<Goal>, ProtoError> {
        Ok(all(self.db())?.into_iter().map(|h| h.goal).collect())
    }

    /// The cap of new goals.
    pub fn goal_cap(&self) -> GoalCap {
        let set = self.config("goal_cap");
        set.and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn set_goal_cap(&mut self, cap: GoalCap) -> Result<(), ProtoError> {
        check_cap(&cap)?;
        let text = serde_json::to_string(&cap).map_err(internal)?;
        self.set_config("goal_cap", Some(&text))?;
        self.mutate(|tx, events| append(tx, events, Event::GoalDefaultsChanged(cap)))
    }

    /// A new goal, which does not work yet.
    fn new_goal(&mut self, thread: &ThreadId, text: String) -> Result<(), ProtoError> {
        let h = Held::new(thread, text, self.goal_cap());
        self.mutate(|tx, events| put(tx, events, &h))
    }

    /// Change the goal that `thread` has. True when a turn works on it, which has to end first.
    fn edit_goal(
        &mut self,
        thread: &ThreadId,
        text: Option<String>,
        cap: Option<GoalCap>,
    ) -> Result<bool, ProtoError> {
        cap.as_ref().map(check_cap).transpose()?;
        self.mutate(|tx, events| {
            let mut h = find(tx, thread)?
                .filter(|h| h.goal.status.open())
                .ok_or_else(|| bad("this thread has no goal"))?;
            h.goal.text = text.unwrap_or(h.goal.text);
            h.goal.cap = cap.unwrap_or(h.goal.cap);
            h.again = h.working();
            put(tx, events, &h)?;
            Ok(h.again)
        })
    }

    /// Whether the goal of `thread` goes on now that its turn ended: it was changed. Says so once.
    fn goal_again(&mut self, thread: &ThreadId) -> bool {
        self.mutate(|tx, _| {
            let Some(mut h) = find(tx, thread)?.filter(|h| h.again && !h.working()) else {
                return Ok(false);
            };
            h.again = false;
            write(tx, &h)?;
            // Not when it ended for another reason meanwhile.
            Ok(h.goal.status == GoalStatus::Paused)
        })
        .unwrap_or(false)
    }

    /// What is left of the goal that `thread` is about to work on, or why it may not.
    pub(crate) fn goal_run(&self, thread: &ThreadId) -> Result<GoalRun, ProtoError> {
        let ctx = self.ctx(thread)?;
        can(&ctx)?;
        if ctx.thread.provider == Provider::ClaudeCode && ctx.thread.handoff.is_some() {
            return Err(bad(NO_TALK));
        }
        let h = find(self.db(), thread)?
            .filter(|h| h.goal.status.open())
            .ok_or_else(|| bad("this thread has no goal"))?;
        if h.full() {
            return Err(bad("the goal is at its cap: raise it to go on"));
        }
        let cap = &h.goal.cap;
        Ok(GoalRun {
            first: h.goal.rounds.is_empty(),
            rounds: cap.rounds - h.goal.rounds.len() as u32,
            usd: f64::from(cap.cents) / 100.0 - h.usd,
            tokens: cap.tokens - h.goal.tokens,
            text: h.goal.text,
        })
    }

    /// The turn that works on the goal has begun, and with it a round. Under the lock that
    /// [`Self::goal_run`] was asked in.
    pub(crate) fn goal_begins(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let Some(mut h) = find(tx, thread)?.filter(|h| !h.full()) else {
                return Err(bad("the goal is at its cap"));
            };
            h.goal.status = GoalStatus::Working;
            (h.ending, h.again, h.idle) = (None, false, 0);
            h.since = h.goal.rounds.len();
            h.open_round(now_ms());
            put(tx, events, &h)
        })
    }

    /// The running round used `tokens`, or a tool.
    pub(crate) fn goal_progress(&mut self, thread: &ThreadId, tokens: u64, tool: bool) {
        let done = self.mutate(|tx, events| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(());
            };
            if tool && !h.tools {
                h.tools = true;
                write(tx, &h)?;
            }
            if tokens == 0 {
                return Ok(());
            }
            if let Some(r) = h.goal.rounds.last_mut() {
                r.tokens += tokens;
            }
            let codex = "SELECT provider FROM threads WHERE id = ?1";
            let p = tx.query_row(codex, [&thread.0], |r| r.get(0));
            if !bunshn_client::goals::priced(crate::store::provider_from_i(p.map_err(internal)?)) {
                h.goal.tokens += tokens;
            }
            put_round(tx, events, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
    }

    /// What the running turn has cost so far. False: the cap is reached, and the turn has to end.
    pub(crate) fn goal_cost(&mut self, thread: &ThreadId, usd: f64) -> bool {
        self.mutate(|tx, events| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(true);
            };
            h.live = h.live.max(usd);
            h.count();
            let over = h.spent();
            if over {
                h.ending.get_or_insert(GoalStatus::Capped);
            }
            put_round(tx, events, &h)?;
            Ok(!over)
        })
        .unwrap_or_else(|e| {
            eprintln!("goal: {}", e.message);
            false
        })
    }

    /// A round ended and the goal is not met, for `reason`. True: the next one has begun. False:
    /// none may, and the harness has to be stopped.
    pub(crate) fn goal_next(&mut self, thread: &ThreadId, reason: &str) -> bool {
        self.mutate(|tx, events| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(false);
            };
            let now = now_ms();
            close_round(tx, events, &mut h, reason, now)?;
            let stop = match () {
                _ if h.ending.is_some() => h.ending,
                _ if h.again => Some(GoalStatus::Paused),
                _ if h.full() => Some(GoalStatus::Capped),
                _ if h.stuck() => Some(GoalStatus::Stuck),
                _ => None,
            };
            if stop.is_some() {
                h.ending = stop;
                write(tx, &h)?;
                return Ok(false);
            }
            h.open_round(now);
            put_round(tx, events, &h)?;
            Ok(true)
        })
        .unwrap_or_else(|e| {
            eprintln!("goal: {}", e.message);
            false
        })
    }

    /// Why the turn that works on the goal is about to end; the first reason stands.
    pub(crate) fn goal_ends(&mut self, thread: &ThreadId, how: GoalStatus) {
        let done = self.mutate(|tx, _| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(());
            };
            h.ending.get_or_insert(how);
            write(tx, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
    }

    /// The goals above `thread` that work and are at their cap, by what `thread` spent.
    fn goals_spent_above(&self, thread: &ThreadId) -> Vec<ThreadId> {
        let mut ids = above(self.db(), thread).unwrap_or_default();
        ids.retain(|id| {
            let h = find(self.db(), id).ok().flatten();
            h.is_some_and(|h| h.working() && h.spent())
        });
        ids
    }

    /// Whether the thread's session at the harness may still hold a goal, with which any prompt
    /// would go on without a cap.
    pub(crate) fn goal_armed(&self, thread: &ThreadId) -> bool {
        let sql = "SELECT 1 FROM goal_armed WHERE thread_id = ?1";
        self.db()
            .query_row(sql, [&thread.0], |_| Ok(()))
            .optional()
            // Not known: as if it did.
            .map_or(true, |r| r.is_some())
    }

    pub(crate) fn arm_goal(&self, thread: &ThreadId, on: bool) -> Result<(), ProtoError> {
        let sql = match on {
            true => "INSERT OR IGNORE INTO goal_armed(thread_id) VALUES (?1)",
            false => "DELETE FROM goal_armed WHERE thread_id = ?1",
        };
        self.db()
            .execute(sql, [&thread.0])
            .map(|_| ())
            .map_err(internal)
    }
}

impl Core {
    /// `Request::SetGoal`.
    pub(crate) async fn set_goal(
        &self,
        thread: &ThreadId,
        text: &str,
        cap: Option<GoalCap>,
        anyway: bool,
    ) -> Result<Response, ProtoError> {
        let text = text.trim().to_owned();
        if text.is_empty() || text.chars().count() > TEXT_MAX {
            return Err(bad(format!("a goal has 1 to {TEXT_MAX} characters")));
        }
        let ctx = lock(&self.store).ctx(thread)?;
        can(&ctx)?;
        if cap.is_some() {
            lock(&self.store).user_wrote(thread)?;
            if lock(&self.store).edit_goal(thread, Some(text), cap)? {
                self.interrupt(thread, ctx.thread.provider).await?;
            }
            return Ok(Response::Ok);
        }
        if ctx.thread.status != ThreadStatus::Idle {
            return Err(bad("a turn is already in progress"));
        }
        // The cap is given to Claude as it starts, so the one that runs has to end.
        let would_end = self.claude.background(thread);
        if !anyway && !would_end.is_empty() {
            return Ok(Response::GoalWouldEnd(would_end));
        }
        {
            let mut st = lock(&self.store);
            st.user_wrote(thread)?;
            st.new_goal(thread, text)?;
        }
        self.run_goal(thread).await.map(|()| Response::Ok)
    }

    /// Have the agent work on the thread's goal.
    async fn run_goal(&self, thread: &ThreadId) -> Result<(), ProtoError> {
        let text = {
            let st = lock(&self.store);
            match st.goal(thread) {
                Some(g) if g.rounds.is_empty() => format!("/goal {}", g.text),
                _ => AGAIN.to_owned(),
            }
        };
        Box::pin(self.start_prompt(thread.clone(), text, IfRestarting::Goal)).await
    }

    pub(crate) async fn resume_goal(
        &self,
        thread: &ThreadId,
        cap: Option<GoalCap>,
    ) -> Result<Response, ProtoError> {
        {
            let mut st = lock(&self.store);
            if st
                .goal(thread)
                .is_some_and(|g| g.status == GoalStatus::Working)
            {
                return Err(bad("the goal is at work"));
            }
            st.user_wrote(thread)?;
            st.edit_goal(thread, None, cap)?;
        }
        self.run_goal(thread).await.map(|()| Response::Ok)
    }

    pub(crate) async fn pause_goal(&self, thread: &ThreadId) -> Result<Response, ProtoError> {
        let g = lock(&self.store).goal(thread);
        match g.map(|g| g.status) {
            Some(GoalStatus::Working) => {
                lock(&self.store).goal_ends(thread, GoalStatus::Paused);
                self.stop_turn(thread).await?;
            }
            Some(s) if s.open() => self.cancel_resume(thread),
            _ => return Err(bad("this thread has no goal")),
        }
        Ok(Response::Ok)
    }

    pub(crate) async fn clear_goal(&self, thread: &ThreadId) -> Result<Response, ProtoError> {
        let g = {
            let mut st = lock(&self.store);
            let g = st.goal(thread);
            st.mutate(|tx, events| clear(tx, events, thread))?;
            g.ok_or_else(|| bad("this thread has no goal"))?
        };
        if g.status == GoalStatus::Working {
            self.stop_turn(thread).await?;
        }
        Ok(Response::Ok)
    }

    /// A `/goal` command the user wrote as a message. A new goal waits its turn, like any prompt.
    pub(crate) async fn goal_word(
        &self,
        thread: &ThreadId,
        word: Word<'_>,
        whole: &str,
    ) -> Result<Response, ProtoError> {
        match word {
            Word::Show => match lock(&self.store).goal(thread) {
                Some(_) => {}
                None => {
                    return Err(bad(
                        "this thread has no goal: write /goal and what must be true at the end",
                    ));
                }
            },
            Word::Pause => drop(self.pause_goal(thread).await?),
            Word::Resume => drop(self.resume_goal(thread, None).await?),
            Word::Clear => drop(self.clear_goal(thread).await?),
            Word::Set(text) => {
                let waits = {
                    let mut st = lock(&self.store);
                    let ctx = st.ctx(thread)?;
                    can(&ctx)?;
                    let waits = ctx.thread.status != ThreadStatus::Idle || st.restarting;
                    if waits {
                        st.user_wrote(thread)?;
                        st.queue_prompt(thread, whole, true)?;
                    }
                    waits
                };
                if waits {
                    self.claude.make_way(thread);
                    return Ok(Response::Ok);
                }
                if let Response::GoalWouldEnd(what) =
                    self.set_goal(thread, text, None, false).await?
                {
                    let what = what.join(", ");
                    return Err(bad(format!(
                        "the goal would end what runs in the background ({what}): stop it first"
                    )));
                }
                return Ok(Response::Ok);
            }
        }
        lock(&self.store).sent(bunshn_protocol::MessageTo::Thread(thread.clone()), whole);
        Ok(Response::Ok)
    }

    /// The turn of `thread` ended. True when its goal goes on, changed.
    pub(crate) async fn goal_turn_ended(&self, thread: &ThreadId) -> bool {
        let above = lock(&self.store).goals_spent_above(thread);
        for id in above {
            let provider = {
                let mut st = lock(&self.store);
                st.goal_ends(&id, GoalStatus::Capped);
                st.ctx(&id).map(|c| c.thread.provider)
            };
            if let Ok(p) = provider
                && let Err(e) = self.interrupt(&id, p).await
            {
                eprintln!("goal: {}", e.message);
            }
        }
        if !lock(&self.store).goal_again(thread) {
            return false;
        }
        match self.run_goal(thread).await {
            Ok(()) => true,
            Err(e) => {
                let _ = lock(&self.store).note(thread, format!("The goal waits: {}", e.message));
                false
            }
        }
    }
}
