//! Goals: a thread works in rounds until its harness's own check says that the goal is met. All
//! rounds are one turn. Claude (`claude.rs`) and Codex (`codex.rs`) loop by themselves, for
//! OpenCode and Grok Bunshn does (`goalcheck.rs`); what is here counts, and says when they must
//! stop.
//!
//! Spending while nobody looks, so:
//! - Only a user's request starts a goal or raises its cap. `/goal` in a prompt that anybody else
//!   sends is no command (`Core::start_prompt`).
//! - Every round begins in [`Store::goal_next`] or [`Store::goal_begins`], and nowhere else. Both
//!   ask [`Held::full`].
//! - When the turn ends, however it ends, the goal no longer works ([`turn_over`], in the same
//!   transaction). Nothing goes on by itself but after a usage limit, where the user planned that,
//!   and after an edit, unless it was stopped, paused, settled or archived meanwhile.
//! - A goal that a usage limit stopped goes on only with `IfRestarting::Resume` (the user's plan)
//!   and `IfRestarting::GoOn` (the user's button). No text does that. `Limited` stands only as
//!   long as that limit does: whatever ends the plan or moves the thread on pauses the goal
//!   ([`pause_limited`]).

use bunshn_client::goals::{Word, minutes, money, round_ms, rounds, stops_at, time, worked_ms};
use bunshn_protocol::{
    Event, GOAL_NOTE, Goal, GoalCap, GoalRound, GoalStatus, PermissionMode, ProtoError, Provider,
    Response, Role, ThreadId, ThreadOrigin, TurnId, Usage,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};
use serde::{Deserialize, Serialize};

use crate::{
    Core, IfRestarting, goalcheck,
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
    /// Tokens of a harness that says what its work costs, before it has said so.
    #[serde(default)]
    unpriced: u64,
    /// The harness's process ends with the turn, and these with it.
    #[serde(default)]
    takes: Option<Vec<String>>,
    /// Queued prompts that the next round takes along (Bunshn's loop only).
    #[serde(default)]
    heard: Vec<i64>,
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
            _ if goalcheck::loops(p) => goalcheck::first_prompt(&self.text, self.first),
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
            unpriced: 0,
            takes: None,
            heard: Vec::new(),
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

    /// The harness was asked for the cost. Where it is nothing, the cap's tokens count.
    fn priced(&mut self) {
        let tokens = std::mem::take(&mut self.unpriced);
        if self.usd + self.live <= 0.0 {
            self.goal.tokens += tokens;
        }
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
            GoalStatus::Unmet => match g.rounds.last().map_or("", |r| r.reason.as_str()) {
                "" => format!("The goal cannot be met, {after}{cost}."),
                why => format!("The goal cannot be met, {after}{cost}: {why}"),
            },
            GoalStatus::Ended => format!("The goal is over, {after}{cost}."),
            GoalStatus::Capped if self.spent() => {
                format!("Paused at {}, {after}.", stops_at(g, p))
            }
            GoalStatus::Capped => format!("Paused {after}."),
            GoalStatus::Stuck if self.idle >= SAME => {
                format!("Paused: {SAME} rounds without a tool call, {after}{cost}.")
            }
            GoalStatus::Stuck => format!("Paused: the same reason {SAME} times, {after}{cost}."),
            _ => return None,
        })
    }

    /// The chat line that ends the goal's turn, with what ended with it.
    fn end_line(&self, p: Provider, now: i64) -> Option<String> {
        let words = self.last_words(p, now);
        match (words, self.takes.as_deref()) {
            (Some(w), Some([])) => Some(format!("{w} Anything it left running ended too.")),
            (Some(w), Some(names)) => Some(format!("{w} Ended with it: {}.", listed(names))),
            (None, Some(names @ [_, ..])) => {
                Some(format!("Ended with the goal's turn: {}.", listed(names)))
            }
            (words, _) => words,
        }
    }
}

/// The names are the agent's words.
fn listed(names: &[String]) -> String {
    let one = |n: &String| -> String {
        let n = bunshn_client::words::visible(n);
        n.trim_end_matches('.').chars().take(80).collect()
    };
    let mut out: Vec<String> = names.iter().take(5).map(one).collect();
    if names.len() > 5 {
        out.push(format!("{} more", names.len() - 5));
    }
    out.join(", ")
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

/// A reason is a model's words.
fn cut(reason: &str) -> String {
    let shown = bunshn_client::words::visible(reason);
    shown.chars().take(REASON_MAX).collect()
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
    r.reason = cut(reason);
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
    h.priced();
    h.goal.status = match h.ending.take() {
        Some(s) => s,
        None if end.iter().any(limited) => GoalStatus::Limited,
        None if stopped => GoalStatus::Paused,
        None if !ok => GoalStatus::Failed,
        None => GoalStatus::Ended,
    };
    // Changed or not, it waits for the reset now.
    h.again &= h.goal.status != GoalStatus::Limited;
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
    match h.end_line(provider, now) {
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

/// `thread` was settled: its goal begins no other round.
pub fn settled(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
) -> Result<(), ProtoError> {
    stays(tx, thread)?;
    let Some(mut h) = find(tx, thread)?.filter(|h| h.working() && h.ending.is_none()) else {
        return Ok(());
    };
    h.ending = Some(GoalStatus::Paused);
    write(tx, &h)?;
    let line = "The goal pauses after this round: the thread was settled.";
    say(tx, events, thread, line.to_owned())
}

/// A goal that was changed does not go on by itself after all. True when it would have.
pub fn stays(tx: &Transaction<'_>, thread: &ThreadId) -> Result<bool, ProtoError> {
    let Some(mut h) = find(tx, thread)?.filter(|h| h.again) else {
        return Ok(false);
    };
    h.again = false;
    write(tx, &h).map(|()| true)
}

/// What was planned after the usage limit that stopped the goal of `thread` is off, or the thread
/// moved on without it: only the user has the goal go on now.
pub fn pause_limited(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
) -> Result<(), ProtoError> {
    let h = find(tx, thread)?.filter(|h| h.goal.status == GoalStatus::Limited);
    let Some(mut h) = h else {
        return Ok(());
    };
    (h.goal.status, h.again) = (GoalStatus::Paused, false);
    put(tx, events, &h)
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
    for mut h in all(tx)? {
        if !h.working() {
            // The last server ended before it went on.
            stays(tx, &h.goal.thread_id)?;
            continue;
        }
        h.goal.status = GoalStatus::Failed;
        (h.usd, h.live) = (h.usd + h.live, 0.0);
        (h.ending, h.again) = (None, false);
        h.priced();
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
    // Nothing checks its rounds: it has no goals, and Bunshn's loop (`goalcheck.rs`) does not know it.
    if t.provider == Provider::Antigravity {
        return Err(bad("goals do not work with Antigravity"));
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

    /// Whether the goal of `thread` waits for a usage limit with it.
    pub(crate) fn goal_limited(&self, thread: &ThreadId) -> bool {
        self.goal(thread)
            .is_some_and(|g| g.status == GoalStatus::Limited)
    }

    /// Whether the goal of `thread` goes on now that its turn ended: it was changed, and did not
    /// end for another reason meanwhile. Asked again under the lock the turn begins in.
    pub(crate) fn goal_again(&self, thread: &ThreadId) -> bool {
        let h = find(self.db(), thread).ok().flatten();
        h.is_some_and(|h| h.again && h.goal.status == GoalStatus::Paused)
    }

    /// See [`stays`].
    pub(crate) fn goal_stays(&mut self, thread: &ThreadId) -> bool {
        self.mutate(|tx, _| stays(tx, thread)).unwrap_or(false)
    }

    /// The user pauses a goal whose turn failed: a limit found to be why ([`Self::goal_was_limited`])
    /// does not have it go on any more.
    fn pause_failed(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let h = find(tx, thread)?.filter(|h| h.goal.status == GoalStatus::Failed);
            let Some(mut h) = h else { return Ok(()) };
            (h.goal.status, h.again) = (GoalStatus::Paused, false);
            put(tx, events, &h)
        })
    }

    /// What failed `turn` was a usage limit after all. Only where that turn worked on the goal:
    /// one that failed before does not wait for a limit of the user's own turn.
    pub(crate) fn goal_was_limited(&mut self, thread: &ThreadId, turn: &TurnId) {
        let done = self.mutate(|tx, events| {
            let h = find(tx, thread)?.filter(|h| h.goal.status == GoalStatus::Failed);
            let Some(mut h) = h else { return Ok(()) };
            let began: i64 = tx
                .query_row(
                    "SELECT started_at FROM turns WHERE turn_id = ?1",
                    [&turn.0],
                    |r| r.get(0),
                )
                .map_err(internal)?;
            if (h.goal.rounds.last()).is_none_or(|r| r.started_at < began) {
                return Ok(());
            }
            (h.goal.status, h.again) = (GoalStatus::Limited, false);
            put(tx, events, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
    }

    /// The process that works on the goal ends with its turn, and `running` with it.
    pub(crate) fn goal_takes(&mut self, thread: &ThreadId, running: Vec<String>) {
        let done = self.mutate(|tx, _| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(());
            };
            h.takes = Some(running);
            write(tx, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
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
            h.takes = None;
            h.heard.clear();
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
            } else if h.usd + h.live <= 0.0 {
                h.unpriced += tokens;
            }
            put_round(tx, events, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
    }

    /// What the running turn has cost so far, 0 when its harness does not say. False: the cap is reached, and the turn has to end.
    pub(crate) fn goal_cost(&mut self, thread: &ThreadId, usd: f64) -> bool {
        self.mutate(|tx, events| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(true);
            };
            h.live = h.live.max(usd);
            h.count();
            h.priced();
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
            let asks = crate::questions::asked_now(tx, thread)?;
            let stop = match () {
                _ if h.ending.is_some() => h.ending,
                _ if asks => Some(GoalStatus::Paused),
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

    /// Why the turn that works on the goal is about to end; the first reason stands, but for a
    /// pause during a round that met the goal.
    pub(crate) fn goal_ends(&mut self, thread: &ThreadId, how: GoalStatus) {
        let done = self.mutate(|tx, _| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(());
            };
            let judged = matches!(how, GoalStatus::Met | GoalStatus::Unmet);
            if judged && h.ending == Some(GoalStatus::Paused) {
                h.ending = Some(how);
            }
            h.ending.get_or_insert(how);
            write(tx, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
    }

    /// [`Self::goal_ends`], as Bunshn's own check found for `reason`.
    pub(crate) fn goal_judged(&mut self, thread: &ThreadId, how: GoalStatus, reason: &str) {
        let done = self.mutate(|tx, _| {
            let Some(mut h) = find(tx, thread)?.filter(Held::working) else {
                return Ok(());
            };
            if let Some(r) = h.goal.rounds.last_mut() {
                r.reason = cut(reason);
            }
            write(tx, &h)
        });
        if let Err(e) = done {
            eprintln!("goal: {}", e.message);
        }
        self.goal_ends(thread, how);
    }

    /// The user wants the first queued prompt read now: the goal's next round takes it along.
    /// False when no goal works on the thread in Bunshn's loop.
    pub(crate) fn goal_hears(&mut self, thread: &ThreadId) -> Result<bool, ProtoError> {
        let first = self.first_queued(thread);
        let loops = goalcheck::loops(self.ctx(thread)?.thread.provider);
        self.mutate(|tx, _| {
            let h = find(tx, thread)?.filter(|h| loops && h.working());
            let (Some(mut h), Some(id)) = (h, first) else {
                return Ok(false);
            };
            h.heard.push(id);
            write(tx, &h).map(|()| true)
        })
    }

    /// What the round that begins takes along, out of the queue and into the chat.
    pub(crate) fn goal_heard(&mut self, thread: &ThreadId) -> Vec<String> {
        let heard = self.mutate(|tx, _| {
            let Some(mut h) = find(tx, thread)?.filter(|h| !h.heard.is_empty()) else {
                return Ok(Vec::new());
            };
            let heard = std::mem::take(&mut h.heard);
            write(tx, &h).map(|()| heard)
        });
        let mut texts = Vec::new();
        for id in heard.unwrap_or_default() {
            // One that the user took back meanwhile is not there.
            if let Ok((p, _)) = self.take_queued(thread, id)
                && let Err(e) = self.steered(thread, &p.text).map(|()| texts.push(p.text))
            {
                eprintln!("goal: {}", e.message);
            }
        }
        texts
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
        if !lock(&self.store).free(&ctx.thread) {
            return Err(bad("a turn is already in progress"));
        }
        // With what else waits for the thread's worktree (`setup.rs`).
        {
            let mut st = lock(&self.store);
            if st.setup_waits(thread) {
                st.user_wrote(thread)?;
                st.queue_prompt(thread, &format!("/goal {text}"), true)?;
                return Ok(Response::Ok);
            }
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
        self.run_goal(thread, false).await.map(|()| Response::Ok)
    }

    /// Have the agent work on the thread's goal. `again`: by itself, because it was changed.
    async fn run_goal(&self, thread: &ThreadId, again: bool) -> Result<(), ProtoError> {
        let text = {
            let st = lock(&self.store);
            match st.goal(thread) {
                Some(g) if g.rounds.is_empty() => format!("/goal {}", g.text),
                _ => AGAIN.to_owned(),
            }
        };
        Box::pin(self.start_prompt(thread.clone(), text, IfRestarting::Goal { again })).await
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
        self.run_goal(thread, false).await.map(|()| Response::Ok)
    }

    pub(crate) async fn pause_goal(&self, thread: &ThreadId) -> Result<Response, ProtoError> {
        let g = lock(&self.store).goal(thread);
        match g.map(|g| g.status) {
            Some(GoalStatus::Working) => {
                lock(&self.store).goal_ends(thread, GoalStatus::Paused);
                self.stop_turn(thread).await?;
            }
            Some(s) if s.open() => {
                lock(&self.store).pause_failed(thread)?;
                self.cancel_resume(thread);
            }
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
                    let waits = !st.free(&ctx.thread) || st.restarting;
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
        {
            let mut st = lock(&self.store);
            if st.asks(thread) || !st.goal_again(thread) {
                st.goal_stays(thread);
                return false;
            }
        }
        match self.run_goal(thread, true).await {
            Ok(()) => true,
            Err(e) => {
                let mut st = lock(&self.store);
                // Not when it was stopped meanwhile.
                if st.goal_stays(thread) {
                    let _ = st.note(thread, format!("The goal waits: {}", e.message));
                }
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{Request, ThreadStatus};

    use super::*;

    /// A store with a thread whose goal works.
    fn at_work(dir: &std::path::Path) -> (Store, ThreadId) {
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
            panic!("project")
        };
        let create = Request::CreateThread {
            project_id: p.id,
            title: "t".into(),
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
        };
        let Response::Thread(t) = s.handle(create).unwrap() else {
            panic!("thread")
        };
        s.new_goal(&t.id, "g".into()).unwrap();
        begin(&mut s, &t.id);
        (s, t.id)
    }

    fn begin(s: &mut Store, id: &ThreadId) -> TurnId {
        let (_, turn) = s.begin_turn(id, "go").unwrap();
        s.goal_begins(id).unwrap();
        turn
    }

    /// The turn of `id` ends; `cost` is what its harness says of it.
    fn end(s: &mut Store, id: &ThreadId, error: Option<&str>, cost: f64) -> Goal {
        end_after(s, id, error, cost, None)
    }

    /// A usage limit that resets in an hour ends it.
    fn end_limited(s: &mut Store, id: &ThreadId) -> Goal {
        let at = Some(now_ms() + 3_600_000);
        let stop = crate::resume::stopped(id, "5-hour".into(), at, false);
        end_after(s, id, Some("limit"), 0.1, Some(stop))
    }

    fn end_after(
        s: &mut Store,
        id: &ThreadId,
        error: Option<&str>,
        cost: f64,
        before: Option<Event>,
    ) -> Goal {
        let turn_id = s.open_turn(id).unwrap();
        let usage = Usage {
            input_tokens: 1,
            output_tokens: 1,
            cost_usd: cost,
            context_used: None,
            context_window: None,
        };
        let over = Event::TurnCompleted {
            thread_id: id.clone(),
            turn_id: turn_id.clone(),
            ok: error.is_none(),
            error: error.map(str::to_owned),
            usage: Some(usage.clone()),
        };
        let (idle, usage) = (Some(ThreadStatus::Idle), Some(&usage));
        s.finish_turn(
            id,
            &turn_id,
            error.is_none(),
            None,
            (0, 0, 0),
            usage,
            idle,
            before.into_iter().chain([over]).collect(),
        )
        .unwrap();
        s.goal(id).unwrap()
    }

    fn notes(s: &Store) -> Vec<String> {
        let sql = "SELECT text FROM messages WHERE message_id = ?1 ORDER BY id";
        let mut q = s.db().prepare(sql).unwrap();
        let rows = q.query_map([bunshn_protocol::GOAL_NOTE], |r| r.get(0));
        rows.unwrap().map(Result::unwrap).collect()
    }

    fn settle(s: &mut Store, id: &ThreadId) {
        let thread_id = id.clone();
        let settled = true;
        s.handle(Request::SettleThread { thread_id, settled })
            .unwrap();
    }

    /// It was changed, so its turn ends and it is to go on; meanwhile the thread is put away.
    #[test]
    fn a_changed_goal_stays_where_it_was_stopped() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        let archive = Request::ArchiveThread {
            thread_id: id.clone(),
            archived: true,
        };
        let stops: [&dyn Fn(&mut Store); 3] = [
            &|s| assert!(s.goal_stays(&id)),
            &|s| drop(s.handle(archive.clone()).unwrap()),
            &|s| settle(s, &id),
        ];
        for stop in stops {
            assert!(s.edit_goal(&id, Some("other".into()), None).unwrap());
            assert_eq!(
                end(&mut s, &id, Some("interrupted"), 0.1).status,
                GoalStatus::Paused
            );
            assert!(s.goal_again(&id));
            stop(&mut s);
            assert!(!s.goal_again(&id));
            begin(&mut s, &id);
        }
        // Nor after a restart that came in between.
        s.edit_goal(&id, None, None).unwrap();
        end(&mut s, &id, Some("interrupted"), 0.1);
        drop(s);
        let s = Store::open(&dir.join("t.db")).unwrap();
        assert!(!s.goal_again(&id));
    }

    /// Whatever ends the plan pauses the goal that waited with it, so that no later limit of an
    /// ordinary turn has it go on.
    #[test]
    fn a_limited_goal_waits_only_as_long_as_the_plan() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        s.set_auto_resume(true).unwrap();
        let archive = Request::ArchiveThread {
            thread_id: id.clone(),
            archived: true,
        };
        let other = Request::SetThreadProvider {
            thread_id: id.clone(),
            provider: Provider::Codex,
            model: None,
        };
        type Stop<'a> = (&'a str, &'a dyn Fn(&mut Store));
        let stops: [Stop; 6] = [
            ("cancel, stop", &|s| assert!(s.unplan_resume(&id).unwrap())),
            ("settle", &|s| settle(s, &id)),
            ("archive", &|s| drop(s.handle(archive.clone()).unwrap())),
            ("write", &|s| s.user_wrote(&id).unwrap()),
            ("turn", &|s| {
                s.begin_turn(&id, "hi").unwrap();
                end(s, &id, None, 0.1);
            }),
            ("switch", &|s| drop(s.handle(other.clone()).unwrap())),
        ];
        for (how, stop) in stops {
            assert_eq!(end_limited(&mut s, &id).status, GoalStatus::Limited);
            assert!(s.resume_planned(&id) && s.goal_limited(&id));
            stop(&mut s);
            assert_eq!(s.goal(&id).unwrap().status, GoalStatus::Paused, "{how}");
            s.begin_turn(&id, "hi").unwrap();
            let g = end_limited(&mut s, &id);
            assert!(s.resume_planned(&id), "{how}");
            assert_eq!(g.status, GoalStatus::Paused, "{how}");
            begin(&mut s, &id);
        }
        // Also where nothing was planned.
        s.set_auto_resume(false).unwrap();
        assert_eq!(end_limited(&mut s, &id).status, GoalStatus::Limited);
        assert!(!s.unplan_resume(&id).unwrap());
        assert_eq!(s.goal(&id).unwrap().status, GoalStatus::Paused);
    }

    /// Grok's limit is known only after the turn. It is the goal's if that turn was.
    #[test]
    fn a_failed_goal_does_not_wait_for_a_later_limit() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        let own = s.open_turn(&id).unwrap();
        assert_eq!(
            end(&mut s, &id, Some("limit"), 0.1).status,
            GoalStatus::Failed
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (_, later) = s.begin_turn(&id, "hi").unwrap();
        end(&mut s, &id, Some("limit"), 0.1);
        s.goal_was_limited(&id, &later);
        assert_eq!(s.goal(&id).unwrap().status, GoalStatus::Failed);
        s.goal_was_limited(&id, &own);
        assert_eq!(s.goal(&id).unwrap().status, GoalStatus::Limited);
    }

    /// The round that was to end for the change hit a limit: the change waits for the reset, and
    /// a pause is one.
    #[test]
    fn a_changed_goal_at_its_limit_can_be_paused() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        assert!(s.edit_goal(&id, Some("other".into()), None).unwrap());
        assert_eq!(end_limited(&mut s, &id).status, GoalStatus::Limited);
        s.unplan_resume(&id).unwrap();
        assert_eq!(s.goal(&id).unwrap().status, GoalStatus::Paused);
        assert!(!s.goal_again(&id));
    }

    #[test]
    fn a_settled_thread_begins_no_other_round() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        assert!(s.goal_next(&id, "not yet"));
        settle(&mut s, &id);
        settle(&mut s, &id);
        let said = notes(&s);
        let said = said.iter().filter(|n| n.contains("the thread was settled"));
        assert_eq!(said.count(), 1);
        assert!(!s.goal_next(&id, "nor now"));
        let g = end(&mut s, &id, None, 0.1);
        assert_eq!((g.status, g.rounds.len()), (GoalStatus::Paused, 2));
        // But the round that ran can still meet the goal.
        begin(&mut s, &id);
        settle(&mut s, &id);
        s.goal_ends(&id, GoalStatus::Met);
        assert_eq!(end(&mut s, &id, None, 0.1).status, GoalStatus::Met);
    }

    #[test]
    fn tokens_count_where_work_costs_nothing() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        let cap = GoalCap::default().tokens;
        // A cost is not known yet: that is no reason to stop.
        s.goal_progress(&id, cap, true);
        assert!(s.goal_next(&id, "a"));
        assert!(s.goal_cost(&id, 0.5), "it costs money, which counts");
        s.goal_progress(&id, cap, true);
        assert!(s.goal_next(&id, "b"));
        assert_eq!(s.goal(&id).unwrap().tokens, 0);
        end(&mut s, &id, Some("interrupted"), 0.5);

        s.new_goal(&id, "free".into()).unwrap();
        begin(&mut s, &id);
        s.goal_progress(&id, cap - 1, true);
        assert!(s.goal_next(&id, "a") && s.goal_cost(&id, 0.0));
        s.goal_progress(&id, 1, true);
        assert!(!s.goal_cost(&id, 0.0));
        let g = end(&mut s, &id, None, 0.0);
        assert_eq!((g.status, g.tokens), (GoalStatus::Capped, cap));
        let last = notes(&s).pop().unwrap();
        assert!(
            last.starts_with("Paused at 10M tokens, after 2 rounds"),
            "{last}"
        );
        assert!(s.goal_run(&id).is_err());
    }

    #[test]
    fn the_last_line_names_what_ends_with_the_process() {
        let dir = crate::temp::temp_dir("goal");
        let (mut s, id) = at_work(&dir);
        let many = (1..=7).map(|n| format!("server {n}")).collect();
        for (runs, how, line) in [
            (
                vec!["npm run dev".to_owned()],
                GoalStatus::Ended,
                "Ended with it: npm run dev.",
            ),
            (many, GoalStatus::Ended, "server 5, 2 more."),
            (
                vec![],
                GoalStatus::Ended,
                "Anything it left running ended too.",
            ),
            (
                vec!["npm run dev".to_owned()],
                GoalStatus::Paused,
                "Ended with the goal's turn: npm run dev.",
            ),
        ] {
            s.goal_takes(&id, runs);
            s.goal_ends(&id, how);
            end(&mut s, &id, None, 0.1);
            let last = notes(&s).pop().unwrap();
            assert!(last.ends_with(line), "{last}");
            s.new_goal(&id, "g".into()).unwrap();
            begin(&mut s, &id);
        }
        // Another harness ends nothing.
        s.goal_ends(&id, GoalStatus::Ended);
        end(&mut s, &id, None, 0.1);
        assert!(notes(&s).pop().unwrap().ends_with("$0.10."));
    }
}
