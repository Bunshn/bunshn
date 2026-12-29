//! Going on after a usage limit. A limit that stops a turn leaves a `LimitStop` on its thread;
//! the user, or the switch "always", plans when the thread goes on, and the runner of
//! `automation.rs` sends it on then.
//!
//! Spending while nobody looks, so: never for a limit that is a day or more away unless the user
//! asked, at most three times without progress, and only while the plan stands. Whatever moves the
//! thread on (`began`, `clear`) takes the stop away in the same transaction, so a plan can neither
//! fire twice nor for a thread that was archived, settled, deleted or written to since.

use bunshn_client::limits::{Model, counts};
use bunshn_protocol::{
    AccountLimits, Event, LimitState, LimitStop, LimitWindow, ProtoError, Provider, ThreadId,
    ThreadStatus, TurnId,
};
use rusqlite::{Connection, OptionalExtension as _, Transaction, params};

use crate::{
    Core, IfRestarting,
    store::{SeqEvent, Store, append, bad, internal, lock, now_ms},
};

/// What the agent is sent. Marked like everything Bunshn says in the user's place.
pub const GO_ON: &str = "[Bunshn] Continue where you left off.";
/// Resumes in a row that got nowhere, after which only the user goes on.
const TRIES: u32 = 3;
/// The furthest reset that is waited for without the user asking.
const SOON: i64 = 24 * 3_600_000;
/// So late (the computer slept, the server was off) the user is asked again.
const LATE: i64 = 12 * 3_600_000;
/// After the reset, since clocks differ.
const AFTER: i64 = 60_000;
/// No limit is longer than a year; a time beyond that is no time.
const FAR: i64 = 366 * 86_400_000;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS limit_stops(
    thread_id TEXT PRIMARY KEY, name TEXT NOT NULL, resets_at INTEGER, resume_at INTEGER,
    held INTEGER NOT NULL, tries INTEGER NOT NULL, open INTEGER NOT NULL, at INTEGER NOT NULL,
    told INTEGER NOT NULL DEFAULT 0, cancelled INTEGER NOT NULL DEFAULT 0);";

const COLS: &str = "thread_id, name, resets_at, resume_at, held, tries";

/// A stop as a harness reports it. What it did not say is found out later.
pub fn stopped(thread: &ThreadId, name: String, resets_at: Option<i64>, held: bool) -> Event {
    Event::LimitStopChanged {
        thread_id: thread.clone(),
        stop: Some(LimitStop {
            thread_id: thread.clone(),
            name,
            resets_at,
            resume_at: None,
            held,
            tries: 0,
        }),
    }
}

/// What a limit is called in "5-hour limit reached".
pub fn name_of(w: &LimitWindow) -> String {
    let of = w.long.split_once(", ").map(|(_, of)| format!(" {of}"));
    match w.minutes {
        Some(300) => "5-hour".to_owned() + &of.unwrap_or_default(),
        Some(10080) => "7-day".to_owned() + &of.unwrap_or_default(),
        _ => w.long.clone(),
    }
}

fn row(r: &rusqlite::Row<'_>) -> rusqlite::Result<LimitStop> {
    Ok(LimitStop {
        thread_id: ThreadId(r.get(0)?),
        name: r.get(1)?,
        resets_at: r.get(2)?,
        resume_at: r.get(3)?,
        held: r.get(4)?,
        tries: r.get(5)?,
    })
}

fn find(db: &Connection, id: &ThreadId, open: bool) -> Result<Option<LimitStop>, ProtoError> {
    db.prepare_cached(&format!(
        "SELECT {COLS} FROM limit_stops WHERE thread_id = ?1 AND open = ?2"
    ))
    .and_then(|mut q| q.query_row(params![id.0, open], row).optional())
    .map_err(internal)
}

fn always(db: &Connection) -> bool {
    db.query_row(
        "SELECT value FROM config WHERE key = 'auto_resume'",
        [],
        |r| r.get::<_, String>(0),
    )
    .is_ok_and(|v| v == "1")
}

/// Plan `stop` by itself, where that is allowed: with "always", or once the user planned it and
/// it got nowhere.
fn plan(db: &Connection, stop: &mut LimitStop, now: i64) {
    stop.resume_at = stop
        .resets_at
        .filter(|at| at - now <= SOON && !stop.held && stop.tries < TRIES)
        .filter(|_| stop.tries > 0 || always(db))
        .map(|at| at + AFTER);
}

fn put(tx: &Transaction<'_>, events: &mut Vec<SeqEvent>, s: LimitStop) -> Result<(), ProtoError> {
    tx.execute(
        "INSERT INTO limit_stops(thread_id, name, resets_at, resume_at, held, tries, open, at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7)
         ON CONFLICT(thread_id) DO UPDATE SET name = ?2, resets_at = ?3, resume_at = ?4,
                                              held = ?5, tries = ?6, open = 1",
        params![
            s.thread_id.0,
            s.name,
            s.resets_at,
            s.resume_at,
            s.held,
            s.tries,
            now_ms()
        ],
    )
    .map_err(internal)?;
    let thread_id = s.thread_id.clone();
    let stop = Some(s);
    append(tx, events, Event::LimitStopChanged { thread_id, stop })
}

/// A harness said that a limit stops the thread, or (`None`) no longer holds it up.
pub fn reported(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    stop: Option<LimitStop>,
) -> Result<(), ProtoError> {
    let Some(mut stop) = stop else {
        return clear(tx, events, thread);
    };
    let now = now_ms();
    stop.name = stop.name.chars().take(60).collect();
    stop.resets_at = stop
        .resets_at
        .filter(|at| (now - FAR..now + FAR).contains(at));
    stop.tries = find(tx, thread, false)?.map_or(0, |s| s.tries);
    tx.execute("DELETE FROM limit_stops WHERE thread_id = ?1", [&thread.0])
        .map_err(internal)?;
    plan(tx, &mut stop, now);
    put(tx, events, stop)
}

/// The thread is no longer stopped, and nothing is planned for it, nor for a goal that waited
/// with it: what goes on with both asked for the goal before.
pub fn clear(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
) -> Result<(), ProtoError> {
    crate::goal::pause_limited(tx, events, thread)?;
    let open = find(tx, thread, true)?.is_some();
    tx.execute("DELETE FROM limit_stops WHERE thread_id = ?1", [&thread.0])
        .map_err(internal)?;
    if !open {
        return Ok(());
    }
    let thread_id = thread.clone();
    append(
        tx,
        events,
        Event::LimitStopChanged {
            thread_id,
            stop: None,
        },
    )
}

/// A turn begins. One that goes on after a limit as planned (`resumed`) counts as a try until it
/// gets somewhere.
pub fn began(
    tx: &Transaction<'_>,
    events: &mut Vec<SeqEvent>,
    thread: &ThreadId,
    resumed: bool,
) -> Result<(), ProtoError> {
    let stop = find(tx, thread, true)?;
    clear(tx, events, thread)?;
    let Some(s) = stop.filter(|s| resumed && s.resume_at.is_some()) else {
        return Ok(());
    };
    tx.execute(
        "INSERT INTO limit_stops(thread_id, name, held, tries, open, at)
         VALUES (?1, '', 0, ?2, 0, ?3)",
        params![thread.0, s.tries + 1, now_ms()],
    )
    .map_err(internal)?;
    // The user's queue follows once this turn ends well.
    tx.execute("DELETE FROM queue_hold WHERE thread_id = ?1", [&thread.0])
        .map_err(internal)?;
    Ok(())
}

/// The agent did something: the next limit is a new one.
pub fn progress(tx: &Transaction<'_>, thread: &ThreadId) -> Result<(), ProtoError> {
    tx.prepare_cached("UPDATE limit_stops SET tries = 0 WHERE thread_id = ?1 AND open = 0")
        .and_then(|mut q| q.execute([&thread.0]))
        .map(|_| ())
        .map_err(internal)
}

/// The turns that ran when the server ended are over, and what held them up with them.
pub fn set_up(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(SCHEMA)?;
    // Not there in databases from before a plan could be taken back for good.
    let has = db
        .prepare("SELECT 1 FROM pragma_table_info('limit_stops') WHERE name = 'cancelled'")?
        .exists([])?;
    if !has {
        db.execute_batch(
            "ALTER TABLE limit_stops ADD COLUMN cancelled INTEGER NOT NULL DEFAULT 0",
        )?;
    }
    db.execute("DELETE FROM limit_stops WHERE held = 1 OR open = 0", [])?;
    Ok(())
}

impl Store {
    pub fn limit_stop(&self, thread: &ThreadId) -> Option<LimitStop> {
        find(self.db(), thread, true).ok().flatten()
    }

    /// Whether Bunshn goes on with `thread` by itself.
    pub fn resume_planned(&self, thread: &ThreadId) -> bool {
        self.limit_stop(thread)
            .is_some_and(|s| s.resume_at.is_some())
    }

    /// The turn that a limit stopped, of a thread that was to go on by itself: its parent has
    /// not heard of it. Ask before the plan is dropped.
    pub fn unreported_wait(&self, thread: &ThreadId) -> Option<TurnId> {
        let turn = self.last_finished_turn(thread)?;
        let sql = "SELECT 1 FROM turns WHERE turn_id = ?1 AND report_due = 1 AND ok = 0";
        let due = self.db().query_row(sql, [&turn.0], |_| Ok(()));
        (self.resume_planned(thread) && due.is_ok()).then_some(turn)
    }

    pub fn limit_stops(&self) -> Result<Vec<LimitStop>, ProtoError> {
        self.stops_where("open = 1")
    }

    fn stops_where(&self, which: &str) -> Result<Vec<LimitStop>, ProtoError> {
        self.db()
            .prepare(&format!(
                "SELECT {COLS} FROM limit_stops WHERE {which} ORDER BY at, rowid"
            ))
            .and_then(|mut q| q.query_map([], row)?.collect())
            .map_err(internal)
    }

    pub fn auto_resume(&self) -> bool {
        always(self.db())
    }

    /// The switch "Always go on after a reset". On, it also plans the threads that wait now, but
    /// for those whose plan was taken back.
    pub fn set_auto_resume(&mut self, on: bool) -> Result<(), ProtoError> {
        self.set_config("auto_resume", on.then_some("1"))?;
        let waiting = self.stops_where("open = 1 AND cancelled = 0")?;
        self.mutate(|tx, events| {
            append(tx, events, Event::AutoResumeChanged { on })?;
            for mut s in waiting.into_iter().filter(|s| on && s.resume_at.is_none()) {
                plan(tx, &mut s, now_ms());
                if s.resume_at.is_some() {
                    put(tx, events, s)?;
                }
            }
            Ok(())
        })
    }

    /// The user's "Go on at …": also for a reset that is days away, with three new tries.
    pub fn plan_resume(&mut self, thread: &ThreadId) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let mut s = find(tx, thread, true)?
                .filter(|s| !s.held)
                .ok_or_else(|| bad("no usage limit stops this thread"))?;
            let at = s.resets_at;
            let at = at.ok_or_else(|| bad("nobody knows when that limit resets"))?;
            (s.resume_at, s.tries) = (Some(at + AFTER), 0);
            put(tx, events, s)
        })
    }

    /// Take back the plan of `thread`; it stays stopped, and so does its goal. False when there
    /// was none.
    pub fn unplan_resume(&mut self, thread: &ThreadId) -> Result<bool, ProtoError> {
        self.mutate(|tx, events| {
            crate::goal::pause_limited(tx, events, thread)?;
            let Some(mut s) = find(tx, thread, true)?.filter(|s| s.resume_at.is_some()) else {
                return Ok(false);
            };
            s.resume_at = None;
            put(tx, events, s)?;
            tx.execute(
                "UPDATE limit_stops SET cancelled = 1 WHERE thread_id = ?1",
                [&thread.0],
            )
            .map_err(internal)?;
            Ok(true)
        })
    }

    /// The limit that stopped `thread`, once it was found out; still the same stop.
    fn limit_known(&mut self, thread: &ThreadId, w: &LimitWindow) -> Result<(), ProtoError> {
        self.mutate(|tx, events| {
            let Some(mut s) = find(tx, thread, true)?.filter(|s| s.resume_at.is_none()) else {
                return Ok(());
            };
            (s.name, s.resets_at) = (name_of(w), w.resets_at);
            plan(tx, &mut s, now_ms());
            put(tx, events, s)
        })
    }

    /// The limit was not over at the time planned: that was a try too. False when Bunshn does
    /// not go on by itself any more.
    fn still_limited(&mut self, thread: &ThreadId, w: &LimitWindow) -> Result<bool, ProtoError> {
        self.mutate(|tx, events| {
            let Some(mut s) = find(tx, thread, true)?.filter(|s| s.resume_at.is_some()) else {
                return Ok(true);
            };
            (s.name, s.resets_at) = (name_of(w), w.resets_at);
            s.tries += 1;
            plan(tx, &mut s, now_ms());
            let planned = s.resume_at.is_some();
            put(tx, events, s)?;
            Ok(planned)
        })
    }

    /// The plans whose time has come, those that wait longest first.
    fn resumes_due(&self, now: i64) -> Vec<LimitStop> {
        let mut due = self.limit_stops().unwrap_or_default();
        due.retain(|s| s.resume_at.is_some_and(|at| at <= now));
        due
    }

    /// The end of `thread`'s last turn is told to who waits for it (its parent, automations): now
    /// that nothing is planned, or `false` when they know already.
    pub fn tell_stop(&self, thread: &ThreadId) -> bool {
        let told = "UPDATE limit_stops SET told = 1 WHERE thread_id = ?1 AND told = 0";
        (self.db().execute(told, [&thread.0])).is_ok_and(|n| n == 1)
    }

    /// Bunshn does not go on with `thread`, so its last turn ended there after all.
    fn stays_stopped(&self, thread: &ThreadId) {
        let told = self
            .db()
            .query_row(
                "SELECT told FROM limit_stops WHERE thread_id = ?1",
                [&thread.0],
                |r| r.get(0),
            )
            .unwrap_or(true);
        if !told && let Some(turn_id) = self.last_finished_turn(thread) {
            self.end_again(Event::TurnCompleted {
                thread_id: thread.clone(),
                turn_id,
                ok: false,
                error: None,
                usage: None,
            });
        }
    }

    /// Whether `thread` may go on now by its plan. Asked under the lock the turn begins in.
    pub(crate) fn may_resume(&self, thread: &ThreadId) -> Result<(), ProtoError> {
        let t = self.ctx(thread)?.thread;
        let due = self
            .limit_stop(thread)
            .and_then(|s| s.resume_at)
            .is_some_and(|at| at <= now_ms());
        if !due || t.archived || t.settled_at.is_some() || t.status != ThreadStatus::Idle {
            return Err(bad("nothing is planned for this thread now"));
        }
        self.charge_auto(thread).map(drop)
    }
}

/// The full limit that keeps a thread on `model` waiting longest.
fn full<'a>(read: &'a AccountLimits, model: Option<&str>, now: i64) -> Option<&'a LimitWindow> {
    let LimitState::Known(windows) = &read.state else {
        return None;
    };
    let model = Model {
        id: model,
        name: None,
    };
    windows
        .iter()
        .filter(|w| w.full || w.used >= 1000)
        .filter(|w| counts(w, model) && w.resets_at.is_none_or(|at| at > now))
        .max_by_key(|w| w.resets_at.unwrap_or(i64::MAX))
}

impl Core {
    /// `turn` of `thread` failed: find out what the harness did not say of the limit that stopped
    /// it. Grok and Antigravity say nothing that is known, so there the account is asked whether it
    /// was one.
    pub(crate) async fn limit_facts(&self, thread: &ThreadId, turn: &TurnId) {
        let (stop, t) = {
            let st = lock(&self.store);
            let Ok(ctx) = st.ctx(thread) else { return };
            (st.limit_stop(thread), ctx.thread)
        };
        let ask = match &stop {
            Some(s) => s.resets_at.is_none(),
            None => matches!(t.provider, Provider::Grok | Provider::Antigravity),
        };
        if !ask {
            return;
        }
        let start = stop.is_some()
            || (t.provider == Provider::Antigravity && self.antigravity.running().is_some());
        let read = self.plan_limits(t.provider, true, start, false).await;
        let default_model = if t.model.is_none() {
            self.defaults
                .cached(t.provider)
                .and_then(|(m, _)| m.map(|m| m.id))
        } else {
            None
        };
        let model = t.model.as_deref().or(default_model.as_deref());
        let Some(w) = full(&read, model, now_ms()) else {
            return;
        };
        let mut st = lock(&self.store);
        // Something else happened while the harness was asked, which can take half a minute.
        let same = st.ctx(thread).is_ok_and(|c| {
            c.thread.status == ThreadStatus::Idle && c.thread.provider == t.provider
        });
        if !same || st.last_finished_turn(thread).as_ref() != Some(turn) {
            return;
        }
        let known = match stop {
            Some(_) => st.limit_known(thread, w),
            None => {
                let e = stopped(thread, name_of(w), w.resets_at, false);
                st.goal_was_limited(thread, turn);
                st.emit(thread, None, vec![e])
            }
        };
        if let Err(e) = known {
            eprintln!("limits: {}", e.message);
        }
    }

    /// Go on with the threads whose time has come: one for each account in every tick (20 s), so
    /// that a limit that is full again at once stops only one.
    pub(crate) async fn resume_due(&self) {
        let now = now_ms();
        let due = lock(&self.store).resumes_due(now);
        let mut begun = Vec::new();
        for s in due {
            let id = &s.thread_id;
            let Ok(t) = lock(&self.store).ctx(id).map(|c| c.thread) else {
                continue;
            };
            if s.resume_at.is_some_and(|at| now - at > LATE) {
                self.cancel_resume(id);
            } else if !begun.contains(&t.provider) {
                begun.push(t.provider);
                self.resume(id, t.provider, t.model.as_deref()).await;
            }
        }
    }

    async fn resume(&self, thread: &ThreadId, provider: Provider, model: Option<&str>) {
        let read = self.plan_limits(provider, true, true, false).await;
        let default_model = if model.is_none() {
            self.defaults
                .cached(provider)
                .and_then(|(m, _)| m.map(|m| m.id))
        } else {
            None
        };
        let model = model.or(default_model.as_deref());
        // Unknown: only sending shows whether it works.
        if let Some(w) = full(&read, model, now_ms()) {
            match lock(&self.store).still_limited(thread, w) {
                Ok(true) => return,
                Ok(false) => {}
                Err(e) => return eprintln!("limits: {}", e.message),
            }
            return lock(&self.store).stays_stopped(thread);
        }
        let go = self.start_prompt(thread.clone(), GO_ON.to_owned(), IfRestarting::Resume);
        let Err(e) = go.await else { return };
        // A checkout that is being merged, a restart: the next tick tries again. A budget that
        // is spent stays so.
        let spent = {
            let st = lock(&self.store);
            st.resume_planned(thread) && !st.restarting && st.auto_spent(thread)
        };
        if spent {
            if let Err(e) = lock(&self.store).note(thread, e.message) {
                eprintln!("limits: {}", e.message);
            }
            self.cancel_resume(thread);
        }
    }

    /// Take back the plan of `thread`.
    pub(crate) fn cancel_resume(&self, thread: &ThreadId) {
        let mut st = lock(&self.store);
        match st.unplan_resume(thread) {
            Ok(true) => st.stays_stopped(thread),
            Ok(false) => {}
            Err(e) => eprintln!("limits: {}", e.message),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_table_from_before_keeps_its_stops() {
        let db = Connection::open_in_memory().unwrap();
        let old = SCHEMA.replace(", cancelled INTEGER NOT NULL DEFAULT 0", "");
        assert_ne!(old, SCHEMA);
        db.execute_batch(&old).unwrap();
        db.execute(
            "INSERT INTO limit_stops(thread_id, name, resume_at, held, tries, open, at)
             VALUES ('t', '5-hour', 5, 0, 0, 1, 0)",
            [],
        )
        .unwrap();
        for _ in 0..2 {
            set_up(&db).unwrap();
        }
        let left = "SELECT resume_at FROM limit_stops WHERE cancelled = 0";
        let at: i64 = db.query_row(left, [], |r| r.get(0)).unwrap();
        assert_eq!(at, 5);
    }
}
