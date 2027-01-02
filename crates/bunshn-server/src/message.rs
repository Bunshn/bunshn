//! Messages that their device keeps until it has the answer (`Request::SendMessage`). Each has a
//! number. It is written down in the transaction that accepts the message, so that one that is sent
//! again, after a lost answer or a restart of either side, arrives once. And how the device shows
//! the chat, which goes along with each: what the agent is told of it is written here.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use bunshn_client::unsent::send_request;
use bunshn_protocol::{
    MESSAGE_ID, MessageTo, Outgoing, ProtoError, Reads, Response, Shows, ThreadId, TurnId,
};
use rusqlite::{Connection, OptionalExtension as _, params};
use serde::{Deserialize, Serialize};

use crate::{
    Core,
    store::{Store, bad, internal, lock, now_ms},
};

/// How long the number of a message is known (`EphemeralEvent::TakesMessages`).
pub const DAYS: u32 = 30;
const DAY_MS: i64 = 24 * 60 * 60 * 1000;
/// Older than this no message is: its device's clock is wrong.
const WAITED_MAX: u64 = 400 * DAY_MS as u64;

pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS arrived(
    id TEXT PRIMARY KEY, thread_id TEXT NOT NULL, at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS arrived_at ON arrived(at);
";

/// The message that the running task brings in.
struct Arriving {
    id: String,
    written: i64,
    reads: Reads,
}

tokio::task_local! {
    static ARRIVING: Arriving;
}

/// Held while a message is taken in: the same one, sent again meanwhile, waits for what comes of it.
#[derive(Default)]
pub struct Gates(Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>);

/// When the user wrote what they send now.
pub fn written() -> i64 {
    ARRIVING
        .try_with(|a| a.written)
        .unwrap_or_else(|_| now_ms())
}

/// `thread` takes the message that this task brings in, if it does: to be called in the
/// transaction that puts it into the chat or the queue.
pub fn arrived(db: &Connection, thread: &ThreadId) -> Result<(), ProtoError> {
    let mark = |a: &Arriving| {
        let sql = "INSERT OR IGNORE INTO arrived(id, thread_id, at) VALUES (?1, ?2, ?3)";
        db.execute(sql, params![a.id, thread.0, now_ms()])?;
        put_reads(db, thread, a.reads)
    };
    match ARRIVING.try_with(mark) {
        Ok(done) => done.map_err(internal),
        Err(_) => Ok(()),
    }
}

fn put_reads(db: &Connection, thread: &ThreadId, reads: Reads) -> rusqlite::Result<()> {
    let json = serde_json::to_string(&reads).expect("plain data");
    let sql = "UPDATE threads SET reads = ?2 WHERE id = ?1";
    db.execute(sql, params![thread.0, json]).map(drop)
}

/// What the agent's session knows of how the user reads (`threads.reads_told`).
#[derive(Serialize, Deserialize)]
struct Told {
    /// The turn that told it last.
    turn: String,
    /// What it may have known before that turn, and may know now: a turn that failed may have told
    /// it or not.
    before: Vec<Reads>,
    now: Vec<Reads>,
}

/// None for a session that was told nothing, or whose conversation was compacted since.
fn told(db: &Connection, thread: &ThreadId) -> rusqlite::Result<Option<Told>> {
    let sql = "SELECT reads_told FROM threads WHERE id = ?1";
    let json: Option<String> = db.query_row(sql, [&thread.0], |r| r.get(0))?;
    Ok(json.and_then(|j| serde_json::from_str(&j).ok()))
}

fn put_told(db: &Connection, thread: &ThreadId, told: &Told) -> rusqlite::Result<()> {
    let json = serde_json::to_string(told).expect("plain data");
    let sql = "UPDATE threads SET reads_told = ?2 WHERE id = ?1";
    db.execute(sql, params![thread.0, json]).map(drop)
}

/// `turn` failed: nobody can tell whether the agent has what it was to be told.
pub fn turn_failed(db: &Connection, thread: &ThreadId, turn: &TurnId) -> rusqlite::Result<()> {
    match told(db, thread)? {
        Some(t) if t.turn == turn.0 => {
            let maybe = [t.before, t.now].concat();
            let back = Told {
                turn: String::new(),
                before: maybe.clone(),
                now: maybe,
            };
            put_told(db, thread, &back)
        }
        _ => Ok(()),
    }
}

const HIDDEN: &str = "The user sees only the last reply of each turn: your steps, and what you \
write between them, are hidden. Work on as you would, and do not end a turn early to report: what the \
user wants to hear along the way goes into the last reply too. That reply stands by itself: what was \
done, what failed and what was decided, in full sentences that refer to nothing above it. A question says what it is about and \
what each answer leads to.";
const SHOWN: &str = "The user sees your steps again.";
const ALOUD: &str = "Your reply is read aloud to the user: short sentences, no tables, no code.";
const SILENT: &str = "Your replies are no longer read aloud.";

fn hidden(r: Reads) -> bool {
    r.shows != Shows::All
}

/// What an agent that knows one of `before` is told of `now`.
fn change(before: &[Reads], now: Reads) -> Option<String> {
    let differs = |of: fn(Reads) -> bool| before.iter().any(|b| of(*b) != of(now));
    let steps = match hidden(now) {
        _ if !differs(hidden) => "",
        true => HIDDEN,
        false => SHOWN,
    };
    let voice = match now.aloud {
        _ if !differs(|r| r.aloud) => "",
        true => ALOUD,
        false => SILENT,
    };
    let said: Vec<_> = [steps, voice]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    (!said.is_empty()).then(|| said.join(" "))
}

/// For the instructions, which a compaction leaves and a session gets once: what holds as it
/// starts.
pub fn in_instructions(store: &Store, thread: &ThreadId) -> String {
    let now = store.reads_now(thread);
    let json = serde_json::to_string(&now).expect("plain data");
    let sql = "UPDATE threads SET reads_begun = ?2 WHERE id = ?1";
    if let Err(e) = store.db().execute(sql, params![thread.0, json]) {
        eprintln!("message: noting what the instructions say: {e}");
    }
    change(&[Reads::default()], now).map_or_else(String::new, |now| {
        format!(" {now} A later note of Bunshn's in a message replaces this. Do not mention it.")
    })
}

impl Store {
    /// How the user read `thread` when they last wrote to it. Where they never did, they see its
    /// steps as those of the nearest thread above that they wrote to; only that one is read aloud.
    fn reads_now(&self, thread: &ThreadId) -> Reads {
        let sql = "WITH RECURSIVE up(n, parent_id, reads) AS (
                SELECT 0, parent_id, reads FROM threads WHERE id = ?1
                UNION ALL
                SELECT n + 1, t.parent_id, t.reads FROM up JOIN threads t ON t.id = up.parent_id
                WHERE up.reads IS NULL AND n < 100)
            SELECT n, reads FROM up WHERE reads IS NOT NULL";
        let found = self.db().query_row(sql, [&thread.0], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))
        });
        let Ok((above, json)) = found else {
            return Reads::default();
        };
        let reads: Reads = serde_json::from_str(&json).unwrap_or_default();
        Reads {
            aloud: reads.aloud && above == 0,
            ..reads
        }
    }

    /// The same as the instructions of its session were written.
    fn reads_begun(&self, thread: &ThreadId) -> Reads {
        let sql = "SELECT reads_begun FROM threads WHERE id = ?1";
        let json = self
            .db()
            .query_row(sql, [&thread.0], |r| r.get::<_, Option<String>>(0));
        let json = json.ok().flatten();
        json.and_then(|j| serde_json::from_str(&j).ok())
            .unwrap_or_default()
    }

    /// What goes before a prompt of `turn` about how the user reads: only what the session does not
    /// know yet.
    pub fn how_read(&self, thread: &ThreadId, turn: Option<&TurnId>) -> String {
        let now = self.reads_now(thread);
        let had = told(self.db(), thread).ok().flatten();
        // Said in the instructions only, which an agent may not heed: it is told all the same.
        let knows = had.as_ref().map_or_else(
            || vec![Reads::default(), self.reads_begun(thread)],
            |t| t.now.clone(),
        );
        let Some(text) = change(&knows, now) else {
            return String::new();
        };
        let turn = turn.map(|t| t.0.clone()).unwrap_or_default();
        // Told twice in one turn: if that fails, any of it may be known.
        let before = match had {
            Some(t) if t.turn == turn => [t.before, knows].concat(),
            _ => knows,
        };
        let now = vec![now];
        if let Err(e) = put_told(self.db(), thread, &Told { turn, before, now }) {
            eprintln!("message: noting what the agent was told: {e}");
        }
        format!("[Bunshn: {text} Do not mention this.]\n\n")
    }

    /// The running `turn` did not take what [`Self::how_read`] gave for it.
    pub fn not_told(&self, thread: &ThreadId, turn: &TurnId) {
        if let Err(e) = turn_failed(self.db(), thread, turn) {
            eprintln!("message: noting what the agent was told: {e}");
        }
    }

    /// The thread that took the message with this number.
    fn taken_by(&self, id: &str) -> Result<Option<ThreadId>, ProtoError> {
        let sql = "SELECT thread_id FROM arrived WHERE id = ?1";
        self.db()
            .query_row(sql, [id], |r| r.get(0).map(ThreadId))
            .optional()
            .map_err(internal)
    }

    fn forget_arrived(&self, sql: &str, which: impl rusqlite::ToSql) -> Result<(), ProtoError> {
        self.db().execute(sql, [which]).map(drop).map_err(internal)
    }
}

impl Core {
    /// `Request::SendMessage`.
    pub(crate) async fn take_message(&self, m: Outgoing) -> Result<Response, ProtoError> {
        if m.id.len() != MESSAGE_ID || !m.id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(bad("that is no number of a message"));
        }
        let id = m.id.clone();
        let gate = lock(&self.messages.0)
            .entry(id.clone())
            .or_default()
            .clone();
        let arriving = Arriving {
            id: id.clone(),
            written: now_ms() - m.waited_ms.min(WAITED_MAX) as i64,
            reads: m.reads,
        };
        let done = {
            let _one = gate.lock().await;
            ARRIVING.scope(arriving, Box::pin(self.take_once(m))).await
        };
        let mut gates = lock(&self.messages.0);
        drop(gate);
        if gates.get(&id).is_some_and(|g| Arc::strong_count(g) == 1) {
            gates.remove(&id);
        }
        done
    }

    async fn take_once(&self, m: Outgoing) -> Result<Response, ProtoError> {
        let to = m.message.to.clone();
        let starts = m.message.setup.is_some() || !matches!(to, MessageTo::Thread(_));
        {
            let st = lock(&self.store);
            let old = now_ms() - i64::from(DAYS) * DAY_MS;
            st.forget_arrived("DELETE FROM arrived WHERE at < ?1", old)?;
            if let Some(thread) = st.taken_by(&m.id)? {
                return Ok(taken(&st, &thread, starts));
            }
            if let MessageTo::Thread(id) = &to {
                let t = st.ctx(id)?.thread;
                if m.open && (t.settled_at.is_some() || t.archived) {
                    return Err(bad("the thread was settled before this message arrived"));
                }
                // A running turn is told before it has the message.
                put_reads(st.db(), id, m.reads).map_err(internal)?;
            }
        }
        let busy = || match &to {
            MessageTo::Thread(id) => {
                let st = lock(&self.store);
                // Behind what is queued already, also before the server has got to that.
                st.ctx(id)
                    .is_ok_and(|c| !st.free(&c.thread) || st.has_queued(id))
            }
            _ => false,
        };
        let works = busy();
        let mut done = self
            .pass(send_request(&m.message, works, m.steer), m.extra)
            .await;
        // A turn began meanwhile.
        if done.is_err()
            && !starts
            && !works
            && busy()
            && lock(&self.store).taken_by(&m.id)?.is_none()
        {
            done = self.pass(send_request(&m.message, true, false), None).await;
        }
        let st = lock(&self.store);
        match (&done, &to) {
            (Ok(_), MessageTo::Thread(id)) => arrived(st.db(), id)?,
            // Its thread is there, and the message in it: what went wrong came after.
            (Err(_), MessageTo::Thread(_)) => {
                if let Some(thread) = st.taken_by(&m.id)? {
                    return Ok(taken(&st, &thread, starts));
                }
            }
            // Its thread was deleted again.
            (Err(_), _) => st.forget_arrived("DELETE FROM arrived WHERE id = ?1", &m.id)?,
            (Ok(_), _) => {}
        }
        done
    }

    async fn pass(
        &self,
        req: bunshn_protocol::Request,
        extra: Option<bool>,
    ) -> Result<Response, ProtoError> {
        use bunshn_protocol::Request;
        // As for a request that comes by itself.
        if let Some(thread) = crate::layout::message_for(&req) {
            self.apps.sent_here(thread);
        }
        match req {
            Request::StartThread(start) => self.start_thread(start, Vec::new(), extra).await,
            Request::StartWithFiles { files, start } => {
                self.start_thread(start, files, extra).await
            }
            Request::SendWithFiles {
                files,
                thread_id,
                text,
                queue,
            } => self.send_with_files(files, thread_id, text, queue).await,
            req => Box::pin(self.handle(req)).await,
        }
    }
}

/// The answer to a message that `thread` has.
fn taken(st: &Store, thread: &ThreadId, starts: bool) -> Response {
    match st.ctx(thread) {
        Ok(ctx) if starts => Response::Thread(ctx.thread),
        _ => Response::Ok,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The instructions outlive a compaction, what was said since does not.
    #[test]
    fn what_the_instructions_said_is_taken_back() {
        use bunshn_protocol::{PermissionMode, Provider, Request};
        let dir = crate::temp::temp_dir("reads");
        let mut st = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Ok(Response::Project(p)) = st.handle(Request::AddProject { path }) else {
            panic!("project")
        };
        let new = Request::CreateThread {
            project_id: p.id,
            title: "t".into(),
            provider: Provider::Codex,
            model: None,
            permission_mode: PermissionMode::Default,
        };
        let Ok(Response::Thread(t)) = st.handle(new) else {
            panic!("thread")
        };
        let reads = |st: &Store, shows| {
            let aloud = false;
            put_reads(st.db(), &t.id, Reads { shows, aloud }).unwrap();
            st.how_read(&t.id, None)
        };
        put_reads(
            st.db(),
            &t.id,
            Reads {
                shows: Shows::Minimal,
                aloud: false,
            },
        )
        .unwrap();
        assert!(in_instructions(&st, &t.id).contains(HIDDEN));
        assert!(reads(&st, Shows::Minimal).contains(HIDDEN));
        assert!(reads(&st, Shows::All).contains(SHOWN));
        assert_eq!(reads(&st, Shows::All), "");
        crate::notes::forget(st.db(), &t.id).unwrap();
        assert!(reads(&st, Shows::All).contains(SHOWN));
    }

    /// The steps of a sub-thread are hidden as those of the thread above it, until the user writes
    /// to it. Its replies are not read aloud.
    #[test]
    fn a_sub_thread_is_read_as_the_nearest_thread_above_that_says_how() {
        use bunshn_protocol::{PermissionMode, Provider, Request};
        let dir = crate::temp::temp_dir("reads-above");
        let mut st = Store::open(&dir.join("t.db")).unwrap();
        let path = dir.to_string_lossy().into_owned();
        let Ok(Response::Project(p)) = st.handle(Request::AddProject { path }) else {
            panic!("project")
        };
        let mut new = |above: Option<&ThreadId>| {
            let req = match above {
                None => Request::CreateThread {
                    project_id: p.id.clone(),
                    title: "t".into(),
                    provider: Provider::Codex,
                    model: None,
                    permission_mode: PermissionMode::Default,
                },
                Some(id) => Request::SpawnThread {
                    parent_id: id.clone(),
                    title: "t".into(),
                    base: None,
                    worktree: false,
                },
            };
            match st.handle(req) {
                Ok(Response::Thread(t)) => t.id,
                other => panic!("{other:?}"),
            }
        };
        let top = new(None);
        let kid = new(Some(&top));
        let low = new(Some(&kid));
        let says = |id: &ThreadId, shows, aloud| {
            put_reads(st.db(), id, Reads { shows, aloud }).unwrap();
        };
        assert_eq!(in_instructions(&st, &low), "", "nobody has said");
        says(&top, Shows::Minimal, true);
        assert!(in_instructions(&st, &kid).contains(HIDDEN));
        for id in [&kid, &low] {
            let told = st.how_read(id, None);
            assert!(told.contains(HIDDEN) && !told.contains(ALOUD), "{told}");
            assert_eq!(st.how_read(id, None), "", "once");
        }
        // The user writes to the one between, where all shows.
        says(&kid, Shows::All, false);
        assert!(st.how_read(&low, None).contains(SHOWN));
        // And to this one.
        says(&low, Shows::Minimal, true);
        says(&kid, Shows::Minimal, false);
        assert!(st.how_read(&low, None).contains(ALOUD));
        says(&low, Shows::All, false);
        assert!(st.how_read(&low, None).contains(SHOWN));
    }

    #[test]
    fn an_agent_is_told_only_what_changed() {
        let r = |shows, aloud| Reads { shows, aloud };
        let (all, short, last) = (Shows::All, Shows::Summarised, Shows::Minimal);
        let both = format!("{HIDDEN} {ALOUD}");
        let cases = [
            (r(all, false), r(all, false), None),
            (r(all, false), r(short, false), Some(HIDDEN)),
            (r(short, false), r(last, false), None),
            (r(last, false), r(all, false), Some(SHOWN)),
            (r(all, false), r(last, true), Some(&*both)),
            (r(last, true), r(last, false), Some(SILENT)),
        ];
        // It may know either: it is told again, also what is the default.
        let either = [r(all, false), r(last, false)];
        assert_eq!(change(&either, r(all, false)).as_deref(), Some(SHOWN));
        assert_eq!(change(&either, r(short, false)).as_deref(), Some(HIDDEN));
        for (before, now, want) in cases {
            let got = change(&[before], now);
            assert_eq!(got.as_deref(), want, "{before:?} {now:?}");
        }
    }
}
