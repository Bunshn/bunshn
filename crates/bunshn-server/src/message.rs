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

/// What the agent's session was told of how the user reads (`threads.reads_told`).
#[derive(Serialize, Deserialize)]
struct Told {
    /// The turn that told it, and what it knew before: a turn that fails may not have.
    turn: String,
    before: Reads,
    now: Reads,
}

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

/// `turn` failed: what it was to tell the agent goes with the next prompt again.
pub fn turn_failed(db: &Connection, thread: &ThreadId, turn: &TurnId) -> rusqlite::Result<()> {
    match told(db, thread)? {
        Some(t) if t.turn == turn.0 => {
            let back = Told {
                turn: String::new(),
                before: t.before,
                now: t.before,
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

/// What an agent that knows `before` is told of `now`.
fn change(before: Reads, now: Reads) -> Option<String> {
    let steps = match (hidden(before), hidden(now)) {
        (false, true) => HIDDEN,
        (true, false) => SHOWN,
        _ => "",
    };
    let voice = match (before.aloud, now.aloud) {
        (false, true) => ALOUD,
        (true, false) => SILENT,
        _ => "",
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
    let now = change(Reads::default(), store.reads(thread));
    now.map_or_else(String::new, |now| {
        format!(" {now} A later note of Bunshn's in a message replaces this. Do not mention it.")
    })
}

impl Store {
    /// How the user read `thread` when they last wrote to it.
    fn reads(&self, thread: &ThreadId) -> Reads {
        let sql = "SELECT reads FROM threads WHERE id = ?1";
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
        let now = self.reads(thread);
        let had = told(self.db(), thread).ok().flatten();
        let knows = had.as_ref().map(|t| t.now).unwrap_or_default();
        let Some(text) = change(knows, now) else {
            return String::new();
        };
        let turn = turn.map(|t| t.0.clone()).unwrap_or_default();
        // Told twice in one turn: if that fails, neither is known.
        let before = match had {
            Some(t) if t.turn == turn => t.before,
            _ => knows,
        };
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
                st.ctx(id).is_ok_and(|c| !st.free(&c.thread))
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
        for (before, now, want) in cases {
            let got = change(before, now);
            assert_eq!(got.as_deref(), want, "{before:?} {now:?}");
        }
    }
}
