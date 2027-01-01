//! What a harness's own sub-agents ("helpers") do, for Claude and Codex: their messages and steps,
//! kept beside the thread and not in it, so nothing of theirs touches its turns, unread mark,
//! approvals, search or lookups.

use std::sync::Mutex;

use bunshn_client::{
    helpers::{KEPT, said_line, step_line},
    workers::{INTERRUPTED, is_helper},
};
use bunshn_protocol::{
    EphemeralEvent, Event, HelperNow, HelperSteps, Message, ProtoError, Response, Role, ThreadId,
    ToolCall,
};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::{
    acp_adapter::truncate,
    claude, codex,
    shared::clean_text,
    store::{Store, internal, lock, now_ms, only_reads},
};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS helpers(
    thread_id TEXT NOT NULL, helper TEXT NOT NULL, rev INTEGER NOT NULL, line TEXT NOT NULL,
    cut INTEGER NOT NULL, said INTEGER NOT NULL, PRIMARY KEY(thread_id, helper));
-- A message has a role and a text; a step has no role.
CREATE TABLE IF NOT EXISTS helper_steps(
    id INTEGER PRIMARY KEY AUTOINCREMENT, thread_id TEXT NOT NULL, helper TEXT NOT NULL,
    rev INTEGER NOT NULL, role INTEGER, text TEXT, call_id TEXT, name TEXT, summary TEXT,
    input_json TEXT, ok INTEGER, output TEXT, after_message_id INTEGER, at INTEGER NOT NULL,
    finished_at INTEGER);
CREATE INDEX IF NOT EXISTS helper_steps_of ON helper_steps(thread_id, helper, id);
CREATE INDEX IF NOT EXISTS helper_steps_call ON helper_steps(thread_id, call_id);
-- When a helper was at work, for a rewind: never trimmed, as the steps are. `root` is the helper of
-- the thread it is below, or itself, and `began` is when that one began. `wrote` is the last time
-- it may have changed a file.
CREATE TABLE IF NOT EXISTS helper_runs(
    thread_id TEXT NOT NULL, helper TEXT NOT NULL, root TEXT NOT NULL, began INTEGER NOT NULL,
    wrote INTEGER, ended INTEGER);
CREATE INDEX IF NOT EXISTS helper_runs_of ON helper_runs(thread_id, helper);
";

const USER: i64 = 0;
const ASSISTANT: i64 = 1;
/// Longer ids of a harness are ignored.
const ID: usize = 200;
/// The most bytes of a message, and of a step's input and output.
const TEXT: usize = 16 * 1024;
const PART: usize = 4 * 1024;
/// The most bytes kept of one helper.
const BYTES: i64 = 256 * 1024;
/// The most helpers kept of one thread.
const HELPERS: i64 = 100;
/// Codex has no tool of its own for its agents: their rows have this name.
const AGENT: &str = "subagent";

impl Store {
    /// What it was asked, once.
    pub(crate) fn helper_asked(&mut self, thread: &ThreadId, helper: &str, prompt: &str) {
        self.helper_message(thread, helper, USER, prompt);
    }

    pub(crate) fn helper_said(&mut self, thread: &ThreadId, helper: &str, text: &str) {
        self.helper_message(thread, helper, ASSISTANT, text);
    }

    fn helper_message(&mut self, thread: &ThreadId, helper: &str, role: i64, text: &str) {
        if text.trim().is_empty() {
            return;
        }
        let text = self.clean(text, TEXT);
        self.helper_change(thread, helper, |db, rev| {
            let asked = "SELECT 1 FROM helper_steps WHERE thread_id = ?1 AND helper = ?2
                         AND role = ?3";
            let key = params![thread.0, helper, USER];
            if role == USER && db.prepare_cached(asked)?.exists(key)? {
                return Ok(false);
            }
            db.execute(
                "INSERT INTO helper_steps(thread_id, helper, rev, role, text, at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![thread.0, helper, rev, role, text, now_ms()],
            )?;
            Ok(true)
        });
    }

    /// A step that began. The same `call_id` again replaces it.
    pub(crate) fn helper_step(
        &mut self,
        thread: &ThreadId,
        helper: &str,
        call_id: &str,
        name: &str,
        summary: &str,
        input: &Value,
    ) {
        if call_id.len() > ID {
            return;
        }
        let name = truncate(name, ID);
        let summary = self.short_line(summary);
        let mut input = fit(input);
        clean_text(&mut input, &self.shared_secrets());
        self.helper_change(thread, helper, |db, rev| {
            run_begins(db, thread, helper, true)?;
            if may_write(&name) {
                run_wrote(db, thread, helper)?;
            }
            let values = params![
                thread.0,
                helper,
                call_id,
                rev,
                name,
                summary,
                input,
                now_ms()
            ];
            let replaced = db.execute(
                "UPDATE helper_steps SET rev = ?4, name = ?5, summary = ?6, input_json = ?7,
                        at = ?8, ok = NULL, output = NULL, finished_at = NULL
                 WHERE thread_id = ?1 AND helper = ?2 AND call_id = ?3",
                values,
            )?;
            if replaced == 0 {
                db.execute(
                    "INSERT INTO helper_steps(thread_id, helper, call_id, rev, name, summary,
                                              input_json, at, after_message_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                             COALESCE((SELECT MAX(id) FROM helper_steps WHERE thread_id = ?1
                                       AND helper = ?2 AND role IS NOT NULL), 0))",
                    values,
                )?;
            }
            Ok(true)
        });
    }

    pub(crate) fn helper_step_done(
        &mut self,
        thread: &ThreadId,
        helper: &str,
        call_id: &str,
        ok: bool,
        output: &str,
    ) {
        let output = self.clean(output, PART);
        self.helper_change(thread, helper, |db, rev| {
            let name = "SELECT name FROM helper_steps WHERE thread_id = ?1 AND helper = ?2
                        AND call_id = ?3 AND role IS NULL";
            let name = db
                .prepare_cached(name)?
                .query_row(params![thread.0, helper, call_id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?;
            // One that was dropped may have been anything.
            if name.is_none_or(|n| may_write(&n)) {
                run_wrote(db, thread, helper)?;
            }
            let done = db.execute(
                "UPDATE helper_steps SET rev = ?4, ok = ?5, output = ?6, finished_at = ?7
                 WHERE thread_id = ?1 AND helper = ?2 AND call_id = ?3 AND role IS NULL",
                params![thread.0, helper, call_id, rev, ok, output, now_ms()],
            )?;
            Ok(done > 0)
        });
    }

    /// The helper is at work from now on, if it was not.
    fn helper_begins(&self, thread: &ThreadId, helper: &str) {
        if let Err(e) = run_begins(self.db(), thread, helper, false) {
            eprintln!("failed to store that a helper began: {e}");
        }
    }

    /// The helper works on in the background, also when the one that started it is done.
    fn helper_alone(&self, thread: &ThreadId, helper: &str) {
        let alone = "UPDATE helper_runs SET root = helper
                     WHERE thread_id = ?1 AND helper = ?2 AND ended IS NULL";
        if let Err(e) = self.db().execute(alone, params![thread.0, helper]) {
            eprintln!("failed to store that a helper works on: {e}");
        }
    }

    /// The helper is done, and `below`: those below it too.
    fn helper_ends(&self, thread: &ThreadId, helper: &str, below: bool) {
        self.runs_end(thread, |root, h, _| h == helper || below && root == helper);
    }

    /// The runs still open of which `over(root, helper, began)` holds are over.
    pub(crate) fn runs_end(&self, thread: &ThreadId, over: impl Fn(&str, &str, i64) -> bool) {
        let open = "SELECT rowid, root, helper, began FROM helper_runs
                    WHERE thread_id = ?1 AND ended IS NULL";
        let at = "SELECT name FROM helper_steps
                  WHERE thread_id = ?1 AND helper = ?2 AND role IS NULL AND ok IS NULL";
        let end = || -> rusqlite::Result<()> {
            let mut q = self.db().prepare_cached(open)?;
            let open = q
                .query_map([&thread.0], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<Vec<(i64, String, String, i64)>>>()?;
            for (row, root, helper, began) in open {
                if over(&root, &helper, began) {
                    // A step that was cut off wrote until now, and nothing tells of its end.
                    let at = self.call_ids(at, params![thread.0, helper]);
                    if at.iter().any(|name| may_write(name)) {
                        run_wrote(self.db(), thread, &helper)?;
                    }
                    let end = "UPDATE helper_runs SET ended = ?2 WHERE rowid = ?1";
                    self.db().execute(end, [row, now_ms()])?;
                }
            }
            Ok(())
        };
        if let Err(e) = end() {
            eprintln!("failed to store that a helper ended: {e}");
        }
    }

    /// Without the keys of shared tools, and at most `max` bytes.
    fn clean(&self, text: &str, max: usize) -> String {
        let mut text = text.to_owned();
        clean_text(&mut text, &self.shared_secrets());
        // The mark of a cut is 3 bytes.
        truncate(&text, max - 3)
    }

    /// One change to a helper in a transaction: `f` makes it, with the helper's new `rev`, and
    /// says whether there was one. Then the bounds, its line, and the news of it.
    fn helper_change(
        &mut self,
        thread: &ThreadId,
        helper: &str,
        f: impl FnOnce(&Connection, i64) -> rusqlite::Result<bool>,
    ) {
        if helper.is_empty() || helper.len() > ID {
            return;
        }
        let root = self.ctx(thread).map(|c| c.cwd).unwrap_or_default();
        let changed = self.mutate(|tx, _| change(tx, thread, helper, &root, f).map_err(internal));
        match changed {
            Ok(Some(helper)) => self.ephemeral(EphemeralEvent::HelperChanged {
                thread_id: thread.clone(),
                helper,
            }),
            Ok(None) => {}
            Err(e) => eprintln!("failed to store what a helper did: {}", e.message),
        }
    }

    /// `Request::GetHelpers`.
    pub(crate) fn helpers(&self, thread: &ThreadId) -> Result<Response, ProtoError> {
        self.thread_exists(thread)?;
        let all = self
            .db()
            .prepare_cached("SELECT helper, line, rev, said FROM helpers WHERE thread_id = ?1")
            .and_then(|mut q| {
                q.query_map([&thread.0], |r| {
                    Ok(HelperNow {
                        call_id: r.get(0)?,
                        line: r.get(1)?,
                        rev: r.get::<_, i64>(2)? as u64,
                        said: r.get(3)?,
                    })
                })?
                .collect()
            })
            .map_err(internal)?;
        Ok(Response::Helpers(all))
    }

    /// `Request::GetHelper`.
    pub(crate) fn helper(
        &self,
        thread: &ThreadId,
        helper: &str,
        after: u64,
    ) -> Result<Response, ProtoError> {
        self.thread_exists(thread)?;
        let steps = steps_after(self.db(), thread, helper, after).map_err(internal)?;
        Ok(Response::Helper(steps))
    }

    /// Codex's agent `agent` was started, seen in the thread, or in the log of the agent `at`.
    /// It gets a row there, once.
    fn codex_agent(
        &mut self,
        thread: &ThreadId,
        at: Option<&str>,
        agent: &str,
        title: &str,
        prompt: Option<&str>,
    ) {
        if agent.len() > ID {
            return;
        }
        let has = self.db().query_row(
            "SELECT 1 FROM tool_calls WHERE thread_id = ?1 AND call_id = ?2
             UNION ALL SELECT 1 FROM helper_steps WHERE thread_id = ?1 AND call_id = ?2",
            params![thread.0, agent],
            |_| Ok(()),
        );
        if has.optional().is_ok_and(|has| has.is_none()) {
            let mut input = json!({"description": title});
            if let Some(p) = prompt {
                input["prompt"] = json!(p);
            }
            match at {
                Some(at) => self.helper_step(thread, at, agent, AGENT, title, &input),
                None => self.agent_row(
                    thread,
                    Event::ToolCallStarted {
                        thread_id: thread.clone(),
                        call_id: agent.to_owned(),
                        name: AGENT.to_owned(),
                        input_summary: title.to_owned(),
                        input_json: fit(&input),
                    },
                ),
            }
            self.helper_begins(thread, agent);
        }
        if let Some(p) = prompt {
            self.helper_asked(thread, agent, p);
        }
    }

    /// The turn of Codex's agent `agent` ended: its row is over, if it is still open.
    fn codex_agent_done(&mut self, thread: &ThreadId, agent: &str, turn: &Value) {
        self.helper_ends(thread, agent, false);
        let status = turn["status"].as_str().unwrap_or("completed");
        let last = || {
            let items = turn["items"].as_array().into_iter().flatten().rev();
            let said = items.filter(|i| i["type"] == "agentMessage");
            let said = said.filter_map(|i| i["text"].as_str()).next();
            said.map(str::to_owned).or_else(|| {
                let sql = "SELECT text FROM helper_steps WHERE thread_id = ?1 AND helper = ?2
                           AND role = ?3 ORDER BY id DESC LIMIT 1";
                let key = params![thread.0, agent, ASSISTANT];
                self.db().query_row(sql, key, |r| r.get(0)).ok()
            })
        };
        let output = match status {
            "interrupted" => INTERRUPTED.to_owned(),
            "failed" => turn["error"]["message"]
                .as_str()
                .unwrap_or_default()
                .to_owned(),
            _ => last().unwrap_or_default(),
        };
        let ok = status == "completed";
        let in_thread = self.db().query_row(
            "SELECT 1 FROM tool_calls WHERE thread_id = ?1 AND call_id = ?2 AND name = ?3
             AND ok IS NULL",
            params![thread.0, agent, AGENT],
            |_| Ok(()),
        );
        if in_thread.is_ok() {
            let done = Event::ToolCallFinished {
                thread_id: thread.clone(),
                call_id: agent.to_owned(),
                ok,
                output_excerpt: output,
            };
            return self.agent_row(thread, done);
        }
        let above = self.db().query_row(
            "SELECT helper FROM helper_steps WHERE thread_id = ?1 AND call_id = ?2 AND name = ?3
             AND ok IS NULL",
            params![thread.0, agent, AGENT],
            |r| r.get::<_, String>(0),
        );
        if let Ok(above) = above {
            self.helper_step_done(thread, &above, agent, ok, &output);
        }
    }

    /// The helpers of the thread that are gone, but for those `keep` names: their open rows end
    /// as interrupted, and the steps still open in them. Which rows ended.
    pub(crate) fn helpers_gone(
        &mut self,
        thread: &ThreadId,
        keep: impl Fn(&str) -> bool,
    ) -> Vec<String> {
        let open = "SELECT call_id FROM tool_calls WHERE thread_id = ?1 AND ok IS NULL
                    AND call_id IN (SELECT helper FROM helpers WHERE thread_id = ?1)";
        let mut gone = self.call_ids(open, params![thread.0]);
        gone.retain(|id| !keep(id));
        for call_id in &gone {
            self.steps_gone(thread, call_id);
            let done = Event::ToolCallFinished {
                thread_id: thread.clone(),
                call_id: call_id.clone(),
                ok: false,
                output_excerpt: INTERRUPTED.to_owned(),
            };
            self.agent_row(thread, done);
        }
        self.runs_end(thread, |root, helper, _| !keep(root) || !keep(helper));
        gone
    }

    /// The steps open in `helper` end, and those of the helpers among them.
    fn steps_gone(&mut self, thread: &ThreadId, helper: &str) {
        let open = "SELECT call_id FROM helper_steps
                    WHERE thread_id = ?1 AND helper = ?2 AND role IS NULL AND ok IS NULL";
        for call_id in self.call_ids(open, params![thread.0, helper]) {
            self.helper_step_done(thread, helper, &call_id, false, INTERRUPTED);
            self.steps_gone(thread, &call_id);
        }
    }

    fn call_ids(&self, sql: &str, with: impl rusqlite::Params) -> Vec<String> {
        let ids = self.db().prepare_cached(sql).and_then(|mut q| {
            q.query_map(with, |r| r.get(0))?
                .collect::<rusqlite::Result<Vec<String>>>()
        });
        ids.unwrap_or_else(|e| {
            eprintln!("failed to look up what helpers left open: {e}");
            Vec::new()
        })
    }

    /// A step that went to the background ended.
    fn helper_task_ended(&mut self, thread: &ThreadId, call_id: &str, ok: bool, output: &str) {
        let above = "SELECT helper FROM helper_steps
                     WHERE thread_id = ?1 AND call_id = ?2 AND role IS NULL AND ok IS NULL";
        let above = self
            .db()
            .query_row(above, params![thread.0, call_id], |r| r.get::<_, String>(0));
        if let Ok(above) = above {
            self.helper_step_done(thread, &above, call_id, ok, output);
        }
    }

    /// Without a status: the thread's turn may be over long ago.
    fn agent_row(&mut self, thread: &ThreadId, event: Event) {
        if let Err(e) = self.emit(thread, None, vec![event]) {
            eprintln!("failed to record a helper's row: {}", e.message);
        }
    }
}

fn may_write(tool: &str) -> bool {
    // What another helper does is its own.
    !only_reads(tool) && !is_helper(tool)
}

/// `stray`: nothing told that it began, as of an agent of Claude's that was woken. It may be as old
/// as any that is at work.
fn run_begins(
    db: &Connection,
    thread: &ThreadId,
    helper: &str,
    stray: bool,
) -> rusqlite::Result<()> {
    db.prepare_cached(
        "INSERT INTO helper_runs(thread_id, helper, root, began)
         SELECT ?1, ?2, COALESCE(a.root, ?2), COALESCE(a.began,
            (SELECT MIN(began) FROM helper_runs WHERE thread_id = ?1 AND ended IS NULL AND ?4), ?3)
         FROM (SELECT 1) LEFT JOIN helper_runs a ON a.thread_id = ?1 AND a.ended IS NULL
            AND a.helper IN (SELECT helper FROM helper_steps
                             WHERE thread_id = ?1 AND call_id = ?2 AND role IS NULL)
         WHERE NOT EXISTS (SELECT 1 FROM helper_runs
                           WHERE thread_id = ?1 AND helper = ?2 AND ended IS NULL)
         LIMIT 1",
    )?
    .execute(params![thread.0, helper, now_ms(), stray])
    .map(drop)
}

fn run_wrote(db: &Connection, thread: &ThreadId, helper: &str) -> rusqlite::Result<()> {
    db.prepare_cached(
        "UPDATE helper_runs SET wrote = ?3 WHERE rowid =
            (SELECT MAX(rowid) FROM helper_runs WHERE thread_id = ?1 AND helper = ?2)",
    )?
    .execute(params![thread.0, helper, now_ms()])
    .map(drop)
}

fn change(
    db: &Connection,
    thread: &ThreadId,
    helper: &str,
    root: &str,
    f: impl FnOnce(&Connection, i64) -> rusqlite::Result<bool>,
) -> rusqlite::Result<Option<HelperNow>> {
    let exists = "SELECT 1 FROM threads WHERE id = ?1";
    if !db.prepare_cached(exists)?.exists([&thread.0])? {
        return Ok(None);
    }
    // Counted across the thread's helpers, so that one that was dropped and comes again does not
    // start below what a client has heard.
    let rev: i64 = db.query_row(
        "SELECT COALESCE(MAX(rev), 0) + 1 FROM helpers WHERE thread_id = ?1",
        [&thread.0],
        |r| r.get(0),
    )?;
    if !f(db, rev)? {
        return Ok(None);
    }
    let cut = trim(db, thread, helper)?;
    let (line, said) = line(db, thread, helper, root)?;
    db.execute(
        "INSERT INTO helpers(thread_id, helper, rev, line, cut, said)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)
         ON CONFLICT DO UPDATE SET rev = ?3, line = ?4, cut = cut OR ?5, said = ?6",
        params![thread.0, helper, rev, line, cut, said],
    )?;
    let old =
        "SELECT helper FROM helpers WHERE thread_id = ?1 ORDER BY rev DESC LIMIT -1 OFFSET ?2";
    for table in ["helper_steps", "helpers"] {
        let sql = format!("DELETE FROM {table} WHERE thread_id = ?1 AND helper IN ({old})");
        db.prepare_cached(&sql)?
            .execute(params![thread.0, HELPERS])?;
    }
    Ok(Some(HelperNow {
        call_id: helper.to_owned(),
        line,
        said,
        rev: rev as u64,
    }))
}

/// Drop the oldest entries over the bounds, but not what it was asked. Whether any went.
fn trim(db: &Connection, thread: &ThreadId, helper: &str) -> rusqlite::Result<bool> {
    let mut q = db.prepare_cached(
        "SELECT id, role IS ?3, LENGTH(CAST(CONCAT(text, call_id, name, summary, input_json,
                output) AS BLOB))
         FROM helper_steps WHERE thread_id = ?1 AND helper = ?2 ORDER BY role IS ?3 DESC, id DESC",
    )?;
    let mut rows = q.query(params![thread.0, helper, USER])?;
    let (mut n, mut bytes, mut prompt) = (0, 0, 0);
    let mut from = None;
    while let Some(r) = rows.next()? {
        let (id, asked): (i64, bool) = (r.get(0)?, r.get(1)?);
        bytes += r.get::<_, i64>(2)?;
        if asked {
            prompt = id;
            continue;
        }
        n += 1;
        if n > KEPT || bytes > BYTES {
            from = Some(id);
            break;
        }
    }
    drop(rows);
    let Some(from) = from else {
        return Ok(false);
    };
    db.execute(
        "DELETE FROM helper_steps WHERE thread_id = ?1 AND helper = ?2 AND id <= ?3 AND id != ?4",
        params![thread.0, helper, from, prompt],
    )?;
    Ok(true)
}

/// The newest step still running, else the newest entry; never what it was asked. Whether it is
/// a message.
fn line(
    db: &Connection,
    thread: &ThreadId,
    helper: &str,
    root: &str,
) -> rusqlite::Result<(String, bool)> {
    let sql = "SELECT role, text, call_id, name, summary, input_json, ok FROM helper_steps
               WHERE thread_id = ?1 AND helper = ?2 AND role IS NOT ?3
               ORDER BY (role IS NULL AND ok IS NULL) DESC, id DESC LIMIT 1";
    let line = db
        .prepare_cached(sql)?
        .query_row(params![thread.0, helper, USER], |r| {
            if r.get::<_, Option<i64>>(0)?.is_some() {
                return Ok((said_line(&r.get::<_, String>(1)?), true));
            }
            let step = ToolCall {
                thread_id: thread.clone(),
                call_id: r.get(2)?,
                name: r.get(3)?,
                input_summary: r.get(4)?,
                input_json: r.get(5)?,
                ok: r.get(6)?,
                output_excerpt: None,
                after_message_id: 0,
                started_at: 0,
                finished_at: None,
            };
            Ok((step_line(&step, root), false))
        });
    Ok(line.optional()?.unwrap_or_default())
}

fn steps_after(
    db: &Connection,
    thread: &ThreadId,
    helper: &str,
    after: u64,
) -> rusqlite::Result<HelperSteps> {
    let mut all = HelperSteps::default();
    let kept = db
        .prepare_cached("SELECT rev, cut FROM helpers WHERE thread_id = ?1 AND helper = ?2")?
        .query_row(params![thread.0, helper], |r| {
            Ok((r.get::<_, i64>(0)? as u64, r.get(1)?))
        })
        .optional()?;
    let Some((rev, cut)) = kept else {
        return Ok(all);
    };
    (all.rev, all.cut) = (rev, cut);
    let mut q = db.prepare_cached(
        "SELECT id, role, text, call_id, name, summary, input_json, ok, output, after_message_id,
                at, finished_at
         FROM helper_steps WHERE thread_id = ?1 AND helper = ?2 AND rev > ?3 ORDER BY id",
    )?;
    let after = i64::try_from(after).unwrap_or(i64::MAX);
    let mut rows = q.query(params![thread.0, helper, after])?;
    while let Some(r) = rows.next()? {
        match r.get::<_, Option<i64>>(1)? {
            Some(role) => all.messages.push(Message {
                id: r.get(0)?,
                thread_id: thread.clone(),
                role: if role == USER {
                    Role::User
                } else {
                    Role::Assistant
                },
                text: r.get(2)?,
                created_at: r.get(10)?,
                message_id: None,
            }),
            None => all.tool_calls.push(ToolCall {
                thread_id: thread.clone(),
                call_id: r.get(3)?,
                name: r.get(4)?,
                input_summary: r.get(5)?,
                input_json: r.get(6)?,
                ok: r.get(7)?,
                output_excerpt: r.get(8)?,
                after_message_id: r.get(9)?,
                started_at: r.get(10)?,
                finished_at: r.get(11)?,
            }),
        }
    }
    Ok(all)
}

/// `input` as JSON of at most 4 KiB. Long strings in it are cut, so that it stays JSON that says
/// what the step does.
fn fit(input: &Value) -> String {
    fn cut(v: &Value, max: usize) -> Value {
        match v {
            Value::String(s) => Value::String(truncate(s, max)),
            Value::Array(a) => a.iter().map(|v| cut(v, max)).collect(),
            Value::Object(o) => {
                Value::Object(o.iter().map(|(k, v)| (k.clone(), cut(v, max))).collect())
            }
            other => other.clone(),
        }
    }
    let mut out = input.to_string();
    let mut max = PART / 2;
    while out.len() > PART && max >= 64 {
        out = cut(input, max).to_string();
        max /= 2;
    }
    truncate(&out, PART - 3)
}

/// A line of Claude's stream-json: what its sub-agents do, and what one is asked.
pub(crate) fn claude_line(store: &Mutex<Store>, thread: &ThreadId, v: &Value) {
    let of = v["parent_tool_use_id"].as_str();
    // It may name no helper above; a call of the thread itself is no step, so none is found.
    if v["type"] == "system" && v["subtype"] == "task_notification" {
        let text = |k: &str| v[k].as_str().unwrap_or_default();
        let ok = text("status") == "completed";
        lock(store).helper_task_ended(thread, text("tool_use_id"), ok, text("summary"));
        lock(store).helper_ends(thread, text("tool_use_id"), true);
        return;
    }
    let launched = v["tool_use_result"]["status"] == "async_launched";
    let blocks = v["message"]["content"].as_array().into_iter().flatten();
    for block in blocks {
        let text = |k: &str| block[k].as_str().unwrap_or_default();
        if block["type"] == "tool_result" {
            let (store, id) = (lock(store), text("tool_use_id"));
            if launched {
                store.helper_alone(thread, id);
            } else if v["tool_use_result"]["resumedAgentId"].is_string() {
                store.helper_begins(thread, id);
            } else {
                store.helper_ends(thread, id, true);
            }
        }
        match (v["type"].as_str(), block["type"].as_str(), of) {
            (Some("assistant"), Some("text"), Some(of)) => {
                lock(store).helper_said(thread, of, text("text"));
            }
            (Some("assistant"), Some("tool_use"), of) => {
                let (id, name, input) = (text("id"), text("name"), &block["input"]);
                if let Some(of) = of {
                    let summary = claude::summarize(name, input);
                    lock(store).helper_step(thread, of, id, name, &summary, input);
                }
                if is_helper(name) {
                    let prompt = input["prompt"].as_str().unwrap_or_default();
                    lock(store).helper_begins(thread, id);
                    lock(store).helper_asked(thread, id, prompt);
                }
            }
            (Some("user"), Some("tool_result"), Some(of)) if !launched => {
                let ok = !block["is_error"].as_bool().unwrap_or(false);
                let output = claude::tool_result_text(&block["content"]);
                lock(store).helper_step_done(thread, of, text("tool_use_id"), ok, &output);
            }
            _ => {}
        }
    }
}

/// A Codex item that tells of agents, in the thread or (`at`) in an agent below it. `below`: the
/// agent it names is one of this thread's.
pub(crate) fn codex_spawned(
    store: &Mutex<Store>,
    thread: &ThreadId,
    at: Option<&str>,
    item: &Value,
    below: impl Fn(&str) -> bool,
) {
    let agents: Vec<&Value> = match item["type"].as_str() {
        Some("subAgentActivity") if item["kind"] == "started" => vec![&item["agentThreadId"]],
        Some("collabAgentToolCall") if item["tool"] == "spawnAgent" => item["receiverThreadIds"]
            .as_array()
            .into_iter()
            .flatten()
            .collect(),
        _ => return,
    };
    let prompt = item["prompt"].as_str().filter(|p| !p.trim().is_empty());
    let title = agent_title(item["agentPath"].as_str(), prompt);
    let agents = agents.into_iter().filter_map(Value::as_str);
    for agent in agents.filter(|a| below(a)) {
        lock(store).codex_agent(thread, at, agent, &title, prompt);
    }
}

/// What Codex tells of the agent `params.threadId`, which is below `thread`.
pub(crate) fn codex_below(
    store: &Mutex<Store>,
    thread: &ThreadId,
    method: &str,
    p: &Value,
    below: impl Fn(&str) -> bool,
) {
    let Some(at) = p["threadId"].as_str() else {
        return;
    };
    let item = &p["item"];
    let id = item["id"].as_str().unwrap_or_default();
    match method {
        "item/started" | "item/completed" if codex::is_agent_item(item) => {
            codex_spawned(store, thread, Some(at), item, below);
        }
        "item/started" => {
            if let Some(d) = codex::describe(item) {
                lock(store).helper_step(thread, at, id, &d.name, &d.summary, &d.input);
            }
        }
        "item/completed" if item["type"] == "agentMessage" => {
            let text = item["text"].as_str().unwrap_or_default();
            lock(store).helper_said(thread, at, text);
        }
        "item/completed" if codex::describe(item).is_some() => {
            let (ok, output) = codex::outcome(item);
            lock(store).helper_step_done(thread, at, id, ok, &output);
        }
        // Also of one that is used again.
        "turn/started" => lock(store).helper_begins(thread, at),
        "turn/completed" => lock(store).codex_agent_done(thread, at, &p["turn"]),
        _ => {}
    }
}

/// "/root/read_a" is "Read a"; else the prompt's first line.
fn agent_title(path: Option<&str>, prompt: Option<&str>) -> String {
    let name = path.and_then(|p| p.rsplit('/').next()).unwrap_or_default();
    let name = name.replace(['_', '-'], " ");
    let mut chars = name.trim().chars();
    if let Some(first) = chars.next() {
        return truncate(&format!("{}{}", first.to_uppercase(), chars.as_str()), ID);
    }
    let line = prompt.and_then(|p| p.trim().lines().next());
    truncate(line.unwrap_or("Helper"), ID)
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::Request;

    use super::*;

    fn store(name: &str) -> (Store, ThreadId) {
        let dir = crate::temp::temp_dir(name);
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let new = Request::NewProject { name: "P".into() };
        let Response::Project(p) = s.handle(new).unwrap() else {
            panic!("project")
        };
        (s, p.default_thread_id)
    }

    fn of(s: &Store, t: &ThreadId, helper: &str, after: u64) -> HelperSteps {
        match s.helper(t, helper, after).unwrap() {
            Response::Helper(h) => h,
            r => panic!("{r:?}"),
        }
    }

    fn now(s: &Store, t: &ThreadId) -> Vec<HelperNow> {
        match s.helpers(t).unwrap() {
            Response::Helpers(h) => h,
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn a_helper_keeps_its_prompt_and_its_newest_entries() {
        let (mut s, t) = store("helper-count");
        s.helper_asked(&t, "h", "do it");
        s.helper_asked(&t, "h", "again");
        s.helper_said(&t, "h", "first");
        for i in 0..KEPT {
            s.helper_step(&t, "h", &format!("c{i}"), "Read", "a", &json!({}));
        }
        let all = of(&s, &t, "h", 0);
        let texts: Vec<_> = all.messages.iter().map(|m| m.text.as_str()).collect();
        assert_eq!((texts, all.tool_calls.len()), (vec!["do it"], KEPT));
        assert!(all.cut);
        // Only what changed since, and `rev` goes on though rows were dropped.
        s.helper_step_done(&t, "h", "c5", true, "ok");
        let new = of(&s, &t, "h", all.rev);
        assert_eq!((new.rev, new.messages.len()), (all.rev + 1, 0));
        assert_eq!(new.tool_calls[0].call_id, "c5");
        assert_eq!(of(&s, &t, "nobody", 0), HelperSteps::default());
        assert!(s.helpers(&ThreadId("gone".into())).is_err());
    }

    #[test]
    fn a_helper_keeps_so_many_bytes_and_cuts_on_char_boundaries() {
        let (mut s, t) = store("helper-bytes");
        let long = "é".repeat(20_000);
        s.helper_asked(&t, "h", &long);
        for _ in 0..30 {
            s.helper_said(&t, "h", &long);
        }
        let input = json!({"file_path": "a.txt", "content": long});
        s.helper_step(&t, "h", "c", "Write", &long, &input);
        s.helper_step_done(&t, "h", "c", false, &long);
        let all = of(&s, &t, "h", 0);
        let sizes: Vec<_> = all.messages.iter().map(|m| m.text.len()).collect();
        assert!(sizes.iter().all(|n| *n <= TEXT), "{sizes:?}");
        assert_eq!(all.messages[0].role, Role::User);
        assert!(all.cut && sizes.iter().sum::<usize>() <= BYTES as usize);
        let c = &all.tool_calls[0];
        assert!(c.output_excerpt.as_ref().unwrap().len() <= PART);
        let input: Value = serde_json::from_str(&c.input_json).unwrap();
        assert_eq!(input["file_path"], "a.txt");
        assert!(c.input_json.len() <= PART);
    }

    #[test]
    fn a_thread_keeps_the_helpers_touched_last() {
        let (mut s, t) = store("helper-many");
        for i in 0..HELPERS {
            s.helper_said(&t, &format!("h{i}"), "hi");
        }
        s.helper_said(&t, "h0", "still here");
        let before = now(&s, &t).iter().map(|h| h.rev).max().unwrap();
        s.helper_said(&t, "one more", "hi");
        s.helper_said(&t, &"x".repeat(ID + 1), "ignored");
        let all = now(&s, &t);
        let has = |id: &str| all.iter().any(|h| h.call_id == id);
        assert_eq!(all.len(), HELPERS as usize);
        assert!(has("h0") && !has("h1") && has("one more"));
        assert!(of(&s, &t, "h1", 0).messages.is_empty());
        // One that comes again does not start over.
        s.helper_said(&t, "h1", "back");
        assert!(of(&s, &t, "h1", 0).rev > before);
    }

    #[test]
    fn the_line_says_the_running_step_else_the_newest_entry() {
        let (mut s, t) = store("helper-line");
        let line = |s: &Store| now(s, &t)[0].line.clone();
        s.helper_asked(&t, "h", "the prompt");
        assert_eq!(line(&s), "");
        let read = |f: &str| json!({"file_path": f});
        s.helper_step(&t, "h", "a", "Read", "a.txt", &read("a.txt"));
        s.helper_said(&t, "h", "Looking.");
        assert_eq!(line(&s), "Reading a.txt");
        s.helper_step_done(&t, "h", "a", true, "");
        assert_eq!(line(&s), "Looking.");
    }

    fn start(s: &mut Store, t: &ThreadId, call: &str, name: &str) {
        let started = Event::ToolCallStarted {
            thread_id: t.clone(),
            call_id: call.into(),
            name: name.into(),
            input_summary: String::new(),
            input_json: String::new(),
        };
        s.emit(t, None, vec![started]).unwrap();
    }

    fn rows(s: &mut Store, t: &ThreadId) -> Vec<(String, Option<bool>)> {
        let thread_id = t.clone();
        match s.handle(Request::GetTimeline { thread_id }).unwrap() {
            Response::Timeline(tl) => tl
                .tool_calls
                .into_iter()
                .map(|c| (c.call_id, c.ok))
                .collect(),
            r => panic!("{r:?}"),
        }
    }

    #[test]
    fn a_restart_ends_the_helpers_left_open() {
        let dir = crate::temp::temp_dir("helper-restart");
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let new = Request::NewProject { name: "P".into() };
        let Response::Project(p) = s.handle(new).unwrap() else {
            panic!("project")
        };
        let t = p.default_thread_id;
        start(&mut s, &t, "a", "Agent");
        // Of a harness that tells nothing of its helpers.
        start(&mut s, &t, "other", "task");
        s.helper_step(&t, "a", "b", "Agent", "", &json!({}));
        s.helper_step(&t, "b", "c", "Bash", "", &json!({}));
        // One that has said and done nothing yet.
        s.helper_begins(&t, "new");
        drop(s);
        let mut s = Store::open(&dir.join("t.db")).unwrap();
        let open = "SELECT COUNT(*) FROM helper_runs WHERE ended IS NULL";
        let open: i64 = s.db().query_row(open, [], |r| r.get(0)).unwrap();
        assert_eq!(open, 0);
        assert_eq!(
            rows(&mut s, &t),
            [("a".into(), Some(false)), ("other".into(), None)]
        );
        for (helper, call) in [("a", "b"), ("b", "c")] {
            let step = &of(&s, &t, helper, 0).tool_calls[0];
            assert_eq!((step.call_id.as_str(), step.ok), (call, Some(false)));
        }
    }

    #[test]
    fn the_end_of_a_helper_that_failed_is_no_progress() {
        let (mut s, t) = store("helper-tries");
        let stop = "INSERT INTO limit_stops(thread_id, name, resume_at, held, tries, open, at)
                    VALUES (?1, '', 0, 0, 2, 0, 0)";
        s.db().execute(stop, [&t.0]).unwrap();
        for (call, name, output) in [("a", AGENT, "boom"), ("b", "Agent", INTERRUPTED)] {
            start(&mut s, &t, call, name);
            let done = Event::ToolCallFinished {
                thread_id: t.clone(),
                call_id: call.into(),
                ok: false,
                output_excerpt: output.into(),
            };
            s.emit(&t, None, vec![done]).unwrap();
            let sql = "SELECT tries FROM limit_stops";
            let tries: i64 = s.db().query_row(sql, [], |r| r.get(0)).unwrap();
            assert_eq!(tries, 2, "{name}");
        }
    }

    #[test]
    fn a_step_that_went_to_the_background_ends_when_claude_says_so() {
        let (s, t) = store("helper-async");
        let s = Mutex::new(s);
        let line = |v: Value| claude_line(&s, &t, &v);
        let state = || {
            let steps = of(&lock(&s), &t, "outer", 0).tool_calls;
            (steps[0].ok, steps[0].output_excerpt.clone())
        };
        line(
            json!({"type": "assistant", "parent_tool_use_id": "outer", "message": {"content":
            [{"type": "tool_use", "id": "inner", "name": "Agent", "input": {"prompt": "go"}}]}}),
        );
        line(json!({"type": "user", "parent_tool_use_id": "outer",
            "tool_use_result": {"status": "async_launched"}, "message": {"content":
            [{"type": "tool_result", "tool_use_id": "inner", "content": "started"}]}}));
        assert_eq!(state(), (None, None));
        line(
            json!({"type": "system", "subtype": "task_notification", "tool_use_id": "inner",
            "status": "completed", "summary": "Found it."}),
        );
        assert_eq!(state(), (Some(true), Some("Found it.".into())));
    }

    /// The second of two turns is rewound; each helper is of the first, but for `reused`.
    #[test]
    fn a_rewind_minds_what_a_helper_from_before_may_have_written() {
        let (mut s, t) = store("helper-runs");
        for (id, from, to) in [("one", 1, 2), ("two", 3, i64::MAX)] {
            let turn = "INSERT INTO turns(turn_id, thread_id, started_at, finished_at,
                        before_commit, after_commit) VALUES (?1, ?2, ?3, ?4, ?1, ?1 || '-end')";
            let row = params![id, t.0, from, to];
            s.db().execute(turn, row).unwrap();
        }
        let beside = |s: &Store, turn: &str| {
            let turn = bunshn_protocol::TurnId(turn.into());
            let all = s.worked_beside(&t, &turn).map_err(|e| e.message)?;
            Ok::<_, String>(
                all.into_iter()
                    .map(|b| (b.before, b.after))
                    .collect::<Vec<_>>(),
            )
        };
        let step = |s: &mut Store, helper: &str, tool: &str| {
            let call = format!("{helper}-{tool}");
            s.helper_step(&t, helper, &call, tool, "", &json!({}));
            s.helper_step_done(&t, helper, &call, true, "");
        };
        step(&mut s, "reused", "Write");
        s.helper_ends(&t, "reused", true);
        let first = "UPDATE helper_runs SET began = 1 WHERE helper = ?1";
        s.helper_begins(&t, "reads");
        s.db().execute(first, ["reads"]).unwrap();
        step(&mut s, "reads", "Read");
        assert!(beside(&s, "two").unwrap_err().contains("still working"));
        s.helper_ends(&t, "reads", true);
        assert_eq!(beside(&s, "two"), Ok(Vec::new()));

        // One below another began with that one.
        s.helper_begins(&t, "outer");
        s.db().execute(first, ["outer"]).unwrap();
        s.helper_step(&t, "outer", "inner", "Agent", "", &json!({}));
        step(&mut s, "inner", "Write");
        s.helper_ends(&t, "outer", true);
        assert_eq!(beside(&s, "two"), Ok(vec![("two".into(), None)]));
        assert_eq!(beside(&s, "one"), Ok(vec![("one-end".into(), None)]));
    }

    #[test]
    fn a_helper_is_at_work_from_when_it_is_woken_until_its_last_step_is_cut_off() {
        let (s, t) = store("helper-woken");
        let s = Mutex::new(s);
        let line = |v: Value| claude_line(&s, &t, &v);
        // What a run has: when it began and last wrote, and whether it is over.
        let run = |helper: &str| -> (i64, Option<i64>, bool) {
            let sql = "SELECT began, wrote, ended IS NOT NULL FROM helper_runs
                       WHERE helper = ?1 ORDER BY rowid DESC LIMIT 1";
            let row = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
            lock(&s).db().query_row(sql, [helper], row).unwrap()
        };
        let set = |sql: &str| lock(&s).db().execute(sql, []).unwrap();
        // Its steps come under the call that once started it.
        line(
            json!({"type": "user", "tool_use_result": {"resumedAgentId": "x"}, "message":
            {"content": [{"type": "tool_result", "tool_use_id": "send", "content": "ok"}]}}),
        );
        assert!(!run("send").2);
        set("UPDATE helper_runs SET began = 1");
        line(
            json!({"type": "assistant", "parent_tool_use_id": "old", "message": {"content":
            [{"type": "tool_use", "id": "bash", "name": "Bash", "input": {}}]}}),
        );
        assert_eq!(run("old").0, 1);
        set("UPDATE helper_runs SET wrote = 2");
        line(
            json!({"type": "system", "subtype": "task_notification", "tool_use_id": "old",
            "status": "stopped", "summary": ""}),
        );
        let (_, wrote, over) = run("old");
        assert!(over && wrote > Some(2), "{wrote:?}");

        // Codex's, used again: before its first step, and until its turn is over.
        let agent = json!({"threadId": "a", "turn": {"status": "completed"}});
        for (method, over) in [("turn/started", false), ("turn/completed", true)] {
            codex_below(&s, &t, method, &agent, |_| true);
            assert_eq!(run("a").2, over, "{method}");
        }

        // One in the background outlives the one that started it.
        for (of, id) in [(None, "outer"), (Some("outer"), "inner")] {
            line(
                json!({"type": "assistant", "parent_tool_use_id": of, "message": {"content":
                [{"type": "tool_use", "id": id, "name": "Agent", "input": {"prompt": "go"}}]}}),
            );
        }
        line(json!({"type": "user", "parent_tool_use_id": "outer",
            "tool_use_result": {"status": "async_launched"}, "message": {"content":
            [{"type": "tool_result", "tool_use_id": "inner", "content": "started"}]}}));
        line(json!({"type": "user", "message": {"content":
            [{"type": "tool_result", "tool_use_id": "outer", "content": "done"}]}}));
        assert!(run("outer").2 && !run("inner").2);
    }

    #[test]
    fn an_agent_has_a_title() {
        for (path, prompt, title) in [
            (Some("/root/read_a"), Some("go"), "Read a"),
            (None, Some("Look at it\nthen say"), "Look at it"),
            (None, None, "Helper"),
        ] {
            assert_eq!(agent_title(path, prompt), title);
        }
    }
}
