//! Scripts that keep a widget up to date with no agent, also while no app is open.
//!
//! The script's `update(event, state)` returns the widget's content, and if it likes a small state
//! for its next run. It starts by events of Bunshn's (`EVENTS`), by the clock, or by a button of its
//! widget. Between these nothing runs: [`tend`] sleeps until the next one.
//!
//! One that fails leaves the last content as it is, and the server says so above it. After
//! [`FAILURES`] in a row it stops, until the user presses "Try again" or its agent replaces it.

use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bunshn_client::{
    widgets::{self as form, fit},
    words::visible,
};
use bunshn_protocol::{
    EphemeralEvent, Event, PermissionMode, PrInfo, PrState, ProtoError, ThreadId, ThreadStatus,
};
use rusqlite::{Connection, OptionalExtension as _, Row, params};
use serde_json::{Map, Value, json};
use tokio::sync::{Notify, Semaphore, SemaphorePermit, oneshot};

use crate::{
    Core,
    luau::{self, Answer, Host, Limits, Stopped},
    mcp::{Scope, ToolResult},
    reach::{self, Gate, Right, Wants},
    store::{Store, bad, internal, lock, now_ms},
    widgets::{self, Body},
};

/// `gen`: another number each time the script is put in. `again`: what "Try again" is pressed with.
/// A key is kept once for a host, however many scripts may use it.
pub const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS widget_scripts(
    widget_id TEXT PRIMARY KEY, gen INTEGER NOT NULL, maker TEXT NOT NULL, code TEXT NOT NULL,
    wants TEXT NOT NULL, starts TEXT NOT NULL, every INTEGER, folder TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'null', next INTEGER, failures INTEGER NOT NULL DEFAULT 0,
    trouble TEXT, stopped INTEGER NOT NULL DEFAULT 0, again INTEGER);
CREATE TABLE IF NOT EXISTS script_keys(
    name TEXT NOT NULL, host TEXT NOT NULL, value TEXT NOT NULL, PRIMARY KEY(name, host));";

/// What it asks the user with.
const ASK: &str = bunshn_client::words::WIDGET_SCRIPT;
/// The button that the server puts under its own notice.
pub const AGAIN: &str = "bunshn.again";
const ASK_AGENT: &str = "bunshn.ask";
const FAILURES: i64 = 3;
/// Between two runs of one script that events start. What comes in between is told together.
const GAP: Duration = Duration::from_secs(3);
/// Told to one run.
const EVENTS_MOST: usize = 20;
const PRESSES_MOST: usize = 5;
const STATE_MAX: usize = 16 * 1024;
const WEEK: u64 = 7 * 24 * 60;
/// At once, of all scripts. One that does not stop keeps its place until its thread has
/// ended, so these cannot take the computer.
static PLACES: Semaphore = Semaphore::const_new(4);

const LIMITS: Limits = Limits {
    memory: 16 << 20,
    busy: Duration::from_secs(1),
    whole: Some(Duration::from_secs(60)),
    calls: 50,
    out: 256 * 1024,
};

/// What can start a script, when that is, and what the event has beside its thread.
pub const EVENTS: &[(&str, &str, &str)] = &[
    ("turn.started", "an agent begins a turn", ""),
    ("turn.ended", "a turn ends", "ok"),
    ("thread.created", "a thread is created", ""),
    ("thread.asks", "an agent asks you something", ""),
    ("queue.changed", "the queued prompts change", "queued"),
    ("goal.changed", "the goal changes", ""),
    ("plan.changed", "the plan changes", "done, total"),
    ("files.changed", "a turn is over or files are put back", ""),
    ("git.changed", "a commit, push or branch is made", ""),
    (
        "pull.changed",
        "the pull request or its checks change",
        "pull",
    ),
    (
        "check.failed",
        "a check of the pull request fails",
        "failed",
    ),
];

const PLAN: &str = "this thread is in plan mode, in which a script can only compute";

// --- What an agent gives ---

struct Given {
    code: String,
    wants: Wants,
    on: Vec<&'static str>,
    /// Minutes.
    every: Option<i64>,
}

impl Given {
    fn read(v: &Value) -> Result<Self, String> {
        // Some models write an object as text.
        let read: Option<Value> = v.as_str().and_then(|s| serde_json::from_str(s).ok());
        let v = read.as_ref().unwrap_or(v);
        let fields = v.as_object().ok_or("script: has to be an object")?;
        let known = ["code", "fetch", "run", "keys", "on", "every"];
        if let Some(name) = fields.keys().find(|k| !known.contains(&k.as_str())) {
            let name = fit(name, 40).unwrap_or_default();
            return Err(format!(
                "script.{name}: not known; known are {}",
                known.join(", ")
            ));
        }
        let code = v["code"].as_str().ok_or("script.code: is missing")?;
        if visible(code) != code.replace('\r', "") {
            return Err("script.code: has hidden characters".into());
        }
        let on = match &v["on"] {
            Value::Null => &Vec::new(),
            Value::Array(list) => list,
            _ => return Err("script.on: has to be a list of events".into()),
        };
        let event = |v: &Value| EVENTS.iter().map(|e| e.0).find(|e| v.as_str() == Some(e));
        let on: Option<Vec<_>> = on.iter().map(event).collect();
        let on = on.ok_or_else(|| {
            let known: Vec<_> = EVENTS.iter().map(|e| e.0).collect();
            format!("script.on: known are {}", known.join(", "))
        })?;
        let every = match &v["every"] {
            Value::Null => None,
            v => match v.as_u64().filter(|m| (1..=WEEK).contains(m)) {
                Some(m) => Some(m as i64),
                None => {
                    return Err(format!(
                        "script.every: minutes, a whole number from 1 to {WEEK}"
                    ));
                }
            },
        };
        Ok(Self {
            code: code.replace('\r', ""),
            wants: Wants::read(v)?,
            on,
            every,
        })
    }

    fn when(&self) -> String {
        let every = self.every.map(|m| match m {
            1 => "every minute".to_owned(),
            m => format!("every {m} minutes"),
        });
        let on = EVENTS.iter().filter(|e| self.on.contains(&e.0));
        let on = on.map(|e| format!("when {}", e.1));
        let all: Vec<_> = every.into_iter().chain(on).collect();
        match all.is_empty() {
            true => "now, and when you press a button of it".into(),
            false => all.join("; "),
        }
    }
}

/// Without parts there are none.
fn whole(mut content: Value) -> Value {
    if let Some(o) = content.as_object_mut() {
        o.entry("parts").or_insert_with(|| json!([]));
    }
    content
}

/// `widget_put` with a script. The user is asked only for what it may reach and did not before, and
/// for a key again with each other code: what the code sends with it, no list of hosts tells.
pub async fn put(core: &Core, me: &Scope, args: &Value) -> ToolResult {
    let thread = &me.me.id;
    let why = |e: ProtoError| e.message;
    let given = Given::read(&args["script"])?;
    let mut put = widgets::read_put(me, args)?;
    let Body::Content(content) = put.body else {
        return Err("script: give content with it, at least a title, and not a source".into());
    };
    let content = whole(content);
    form::check(&content, false)?;
    put.body = Body::Content(content.clone());
    let code = given.code.clone();
    let checked = tokio::task::spawn_blocking(move || luau::check(&code)).await;
    checked.map_err(|e| e.to_string())??;

    // One that runs already goes on, but the agent does not start anything by it now.
    let reaches = !given.wants.rights("").is_empty();
    if reaches && me.me.permission_mode == PermissionMode::Plan {
        return Err(PLAN.into());
    }

    let (folder, new, no_value) = {
        let st = lock(&core.store);
        if let Some(id) = &put.id {
            st.mine(Some(me), id).map_err(why)?;
        }
        let folder = match given.wants.run.is_empty() {
            true => String::new(),
            false => {
                let cwd = st.ctx(thread).map_err(why)?.cwd;
                let cwd = crate::files::dunce_canon(cwd.as_ref()).map_err(|e| e.to_string())?;
                let cwd = cwd.to_str().filter(|c| visible(c) == *c);
                cwd.ok_or("script.run: not in a folder of this name")?
                    .to_owned()
            }
        };
        let mut new = given.wants.rights(&folder);
        if let Some(id) = &put.id {
            let kept = st.script(id).map_err(why)?;
            let same = kept.is_some_and(|s| s.code == given.code);
            new.retain(|r| r.kind == "key" && !same || !st.has_right(id, thread, r));
        }
        // A key that is asked about again has its line already.
        let id = put.id.as_deref().unwrap_or_default();
        let more = new.iter().filter(|r| !st.has_right(id, thread, r));
        st.room_for(more.count()).map_err(why)?;
        let keys = given.wants.keys.iter();
        let no_value: Vec<String> = keys
            .filter(|(name, host)| st.key_value(name, host).is_none())
            .map(|(name, _)| name.clone())
            .collect();
        (folder, new, no_value)
    };
    let mut entered = HashMap::new();
    if !new.is_empty() || !no_value.is_empty() {
        let title = content["title"]["text"].as_str().unwrap_or_default();
        let project = put.scope.kind != "thread";
        let card = card(title, &given, &new, &no_value, &folder, project);
        let keys = core.shared.confirm_with_keys(thread, ASK, &card).await?;
        for name in &no_value {
            let key = keys.iter().find(|k| k.0 == *name).map(|k| k.1.0.trim());
            let key = key.filter(|k| !k.is_empty());
            let key = key.ok_or_else(|| format!("the user did not enter the key {name}"))?;
            reach::is_key(key).map_err(|why| format!("{name}: {why}"))?;
            entered.insert(name.clone(), key.to_owned());
        }
    }

    let (tell, told) = oneshot::channel();
    let id = {
        let mut st = lock(&core.store);
        // As it is now: the user may have taken their time.
        let me = Scope::of(&st, thread)?;
        if reaches && me.me.permission_mode == PermissionMode::Plan {
            return Err(PLAN.into());
        }
        let id = st.put_by(&me, put, None).map_err(why)?;
        let kept = st.keep_script(&id, thread, &given, &folder, &new, &entered);
        if let Err(e) = kept {
            return Err(format!(
                "the widget {id} is there, without its script: {}",
                e.message
            ));
        }
        let waits = st.scripts.waits.entry(id.clone()).or_default();
        waits.at_once = true;
        waits.tell.push(tell);
        st.scripts.news.notify_one();
        id
    };
    let ran = tokio::time::timeout(Duration::from_secs(90), told).await;
    Ok(match ran {
        Ok(Ok(Ok(()))) => json!({"id": id, "script": "ran"}),
        Ok(Ok(Err(why))) => json!({"id": id, "script": format!("failed: {why}")}),
        _ => json!({"id": id, "script": "has not run yet"}),
    })
}

/// What the user says yes to: what is new, what it may already, as the two together can be more,
/// and all that the script is.
fn card(
    title: &str,
    given: &Given,
    new: &[Right],
    no_value: &[String],
    folder: &str,
    project: bool,
) -> Value {
    let of = |kind: &str| -> Vec<String> {
        let all = new.iter().filter(|r| r.kind == kind);
        all.map(|r| match kind {
            "key" => format!("{} at {}", r.what, r.at.as_deref().unwrap_or_default()),
            _ => r.what.clone(),
        })
        .collect()
    };
    let (fetch, run, uses) = (of("fetch"), of("run"), of("key"));
    let mut card = json!({
        "widget": title, "when": given.when(),
        "until": "you take it back in Settings > Allowed",
    });
    if !fetch.is_empty() {
        card["fetch"] = fetch.join(", ").into();
    }
    if !run.is_empty() {
        card["run"] = run.join("\n").into();
        card["folder"] = folder.into();
        card["also"] = crate::allowed::FILES.into();
    }
    card["sees"] = match project {
        true => "titles, states and pull requests of this project's threads".into(),
        false => "title, state and pull request of this thread".into(),
    };
    let mut already = given.wants.rights(folder);
    already.retain(|r| !new.contains(r));
    if !already.is_empty() {
        let say = |r: &Right| match r.kind {
            "run" => format!("Run {}", r.what),
            _ => r.text(),
        };
        card["already"] = already
            .iter()
            .map(say)
            .collect::<Vec<_>>()
            .join("\n")
            .into();
    }
    card["later"] = match given.wants.keys.is_empty() {
        true => "its agent can change the code within this, without asking you",
        false => "its agent can change the code within this; with the key only after asking you",
    }
    .into();
    if !uses.is_empty() {
        card["uses"] = uses.join(", ").into();
    }
    if !no_value.is_empty() {
        card["keys"] = json!(no_value);
        let to = no_value.iter().filter_map(|k| given.wants.keys.get(k));
        let to: std::collections::BTreeSet<_> = to.cloned().collect();
        card["goes_to"] = to.into_iter().collect::<Vec<_>>().join(", ").into();
    }
    card["code"] = given.code.clone().into();
    card
}

// --- What is kept ---

struct Kept {
    widget: String,
    generation: i64,
    maker: ThreadId,
    code: String,
    wants: Wants,
    every: Option<i64>,
    folder: String,
    state: Value,
    failures: i64,
}

const COLS: &str = "widget_id, gen, maker, code, wants, every, folder, state, failures";

fn row(r: &Row<'_>) -> rusqlite::Result<Kept> {
    let json = |s: String| serde_json::from_str(&s).unwrap_or_default();
    let wants: Value = json(r.get(4)?);
    Ok(Kept {
        widget: r.get(0)?,
        generation: r.get(1)?,
        maker: ThreadId(r.get(2)?),
        code: r.get(3)?,
        wants: Wants::read(&wants).unwrap_or_default(),
        every: r.get(5)?,
        folder: r.get(6)?,
        state: json(r.get(7)?),
        failures: r.get(8)?,
    })
}

fn right_key(widget: &str, maker: &ThreadId, r: &Right) -> String {
    json!(["script", widget, maker.0, r.kind, r.what, r.at]).to_string()
}

/// What the server says above the content of a widget whose script is in trouble.
pub fn say_trouble(db: &Connection, widget: &str, content: &mut Value, acts: &mut form::Acts) {
    let sql = "SELECT trouble, again, ask FROM widget_scripts
               WHERE widget_id = ?1 AND trouble IS NOT NULL";
    let found = (db.prepare_cached(sql)).and_then(|mut s| {
        let both = |r: &Row<'_>| {
            let n = |i| r.get::<_, Option<i64>>(i);
            Ok((r.get::<_, String>(0)?, n(1)?, n(2)?))
        };
        s.query_row([widget], both).optional()
    });
    let Ok(Some((why, again, ask))) = found else {
        return;
    };
    content["title"]["state"] = "warning".into();
    let Some(parts) = content["parts"].as_array_mut() else {
        return;
    };
    parts.insert(
        0,
        json!({"part": "notice", "state": "warning", "text": why}),
    );
    if let Some(n) = again {
        let does = json!({"action": "script", "fn": "update"});
        let button = json!({"part": "button", "id": AGAIN, "label": "Try again", "do": does});
        parts.insert(1, button);
        acts.insert(AGAIN.into(), (n as u64, String::new()));
    }
    if let Some(n) = ask {
        let why = content["parts"][0]["text"].as_str().unwrap_or_default();
        let say = format!("Its script fails. {why}\nFind the cause and fix the script.");
        let does = json!({"action": "message", "say": say});
        let button =
            json!({"part": "button", "id": ASK_AGENT, "label": "Ask an agent", "do": does});
        let at = 1 + usize::from(again.is_some());
        if let Some(parts) = content["parts"].as_array_mut() {
            parts.insert(at, button);
        }
        acts.insert(ASK_AGENT.into(), (n as u64, String::new()));
    }
}

/// Should the server have ended between a deletion and what follows from it.
pub fn tidy(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "DELETE FROM widget_scripts WHERE widget_id NOT IN (SELECT id FROM widgets);
         DELETE FROM allowed WHERE kind IN ('fetch', 'run', 'key')
             AND json_extract(key, '$[1]') NOT IN (SELECT widget_id FROM widget_scripts);",
    )?;
    unused_keys(db)
}

/// A key goes with the last script that may use it.
fn unused_keys(db: &Connection) -> rusqlite::Result<()> {
    db.execute_batch(
        "DELETE FROM script_keys WHERE NOT EXISTS (SELECT 1 FROM allowed WHERE kind = 'key'
             AND json_extract(key, '$[4]') = name AND json_extract(key, '$[5]') = host);",
    )
}

impl Store {
    fn script(&self, widget: &str) -> Result<Option<Kept>, ProtoError> {
        let sql = format!("SELECT {COLS} FROM widget_scripts WHERE widget_id = ?1");
        (self.db().prepare_cached(&sql))
            .and_then(|mut s| s.query_row([widget], row).optional())
            .map_err(internal)
    }

    fn has_right(&self, widget: &str, maker: &ThreadId, r: &Right) -> bool {
        let sql = "SELECT 1 FROM allowed WHERE key = ?1";
        let found = (self.db().prepare_cached(sql))
            .and_then(|mut s| s.exists([right_key(widget, maker, r)]));
        found.unwrap_or(false)
    }

    fn key_value(&self, name: &str, host: &str) -> Option<String> {
        let sql = "SELECT value FROM script_keys WHERE name = ?1 AND host = ?2";
        let found = self.db().query_row(sql, [name, host], |r| r.get(0));
        let mut value: String = found.ok()?;
        crate::vault::open(&mut value);
        (!crate::vault::is_sealed(&value)).then_some(value)
    }

    /// The keys of scripts, which no agent may see.
    pub fn script_secrets(&self) -> Vec<String> {
        let sql = "SELECT value FROM script_keys";
        let all = (self.db().prepare_cached(sql)).and_then(|mut s| {
            s.query_map([], |r| r.get(0))?
                .collect::<Result<Vec<String>, _>>()
        });
        let mut all = all.unwrap_or_default();
        all.iter_mut().for_each(crate::vault::open);
        all.iter().flat_map(|k| reach::forms(k)).collect()
    }

    /// Whether the access of a script's maker still goes to its widget.
    fn script_reaches(&self, widget: &str, maker: &ThreadId) -> bool {
        // What is gone altogether is told elsewhere.
        let Ok(w) = self.widget_about(widget) else {
            return true;
        };
        Scope::of(self, maker).map_or(true, |me| widgets::reaches(&me, &w.scope))
    }

    /// Put a script to its widget. `new`: what the user has just allowed. What it no longer wants
    /// it may no longer do.
    fn keep_script(
        &mut self,
        widget: &str,
        maker: &ThreadId,
        given: &Given,
        folder: &str,
        new: &[Right],
        keys: &HashMap<String, String>,
    ) -> Result<(), ProtoError> {
        let w = self.widget_about(widget)?;
        let wants = given.wants.rights(folder);
        let tx = self.db.transaction().map_err(internal)?;
        let generation = widgets::next(&tx)?;
        let next = given.every.map(|m| now_ms() + m * 60_000);
        tx.execute(
            "INSERT OR REPLACE INTO widget_scripts(widget_id, gen, maker, code, wants, starts, every,
                 folder, next) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                widget,
                generation as i64,
                maker.0,
                given.code,
                given.wants.json().to_string(),
                json!(given.on).to_string(),
                given.every,
                folder,
                next
            ],
        )
        .map_err(internal)?;
        let scope = i64::from(w.scope.kind != "thread");
        for r in new {
            let sql = "INSERT OR IGNORE INTO allowed(scope, of, key, kind, text, folder, by, at)
                       VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)";
            let at = r.at.as_ref().filter(|_| r.kind == "run");
            let key = right_key(widget, maker, r);
            let its = params![scope, w.scope.id, key, r.kind, r.text(), at, w.by, now_ms()];
            tx.execute(sql, its).map_err(internal)?;
        }
        for (name, value) in keys {
            let mut value = value.clone();
            crate::vault::seal(&mut value).map_err(internal)?;
            let sql = "INSERT OR REPLACE INTO script_keys(name, host, value) VALUES (?1, ?2, ?3)";
            tx.execute(sql, params![name, given.wants.keys.get(name), value])
                .map_err(internal)?;
        }
        let keep: HashSet<String> = (wants.iter())
            .map(|r| right_key(widget, maker, r))
            .collect();
        for (id, key) in lines_of(&tx, widget)? {
            if !keep.contains(&key) {
                tx.execute("DELETE FROM allowed WHERE id = ?1", [id])
                    .map_err(internal)?;
            }
        }
        unused_keys(&tx).map_err(internal)?;
        tx.commit().map_err(internal)?;
        // What was pressed, and maybe said yes to, was the script before.
        if let Some(waits) = self.scripts.waits.get_mut(widget) {
            waits.presses.clear();
        }
        self.kept(EphemeralEvent::AllowedChanged);
        Ok(())
    }

    /// The widget is gone, or has no script any more: so are its rights.
    pub fn drop_script(&mut self, widget: &str) -> Result<(), ProtoError> {
        let sql = "DELETE FROM widget_scripts WHERE widget_id = ?1";
        if self.db().execute(sql, [widget]).map_err(internal)? == 0 {
            return Ok(());
        }
        for (id, _) in lines_of(self.db(), widget)? {
            self.db()
                .execute("DELETE FROM allowed WHERE id = ?1", [id])
                .map_err(internal)?;
        }
        unused_keys(self.db()).map_err(internal)?;
        self.scripts.waits.remove(widget);
        self.kept(EphemeralEvent::AllowedChanged);
        Ok(())
    }

    /// A line was taken off the list.
    pub fn right_gone(&self) {
        if let Err(e) = unused_keys(self.db()) {
            eprintln!("scripts: {e}");
        }
    }

    /// For its maker: what the script is, and how it fares.
    pub fn about_script(&self, widget: &str) -> Option<Value> {
        let sql = "SELECT code, wants, starts, every, trouble FROM widget_scripts
                   WHERE widget_id = ?1";
        let found = self.db().query_row(sql, [widget], |r| {
            let (wants, on): (String, String) = (r.get(1)?, r.get(2)?);
            let mut v: Value = serde_json::from_str(&wants).unwrap_or_default();
            v["code"] = r.get::<_, String>(0)?.into();
            v["on"] = serde_json::from_str(&on).unwrap_or_default();
            v["every"] = r.get::<_, Option<i64>>(3)?.into();
            v["trouble"] = r.get::<_, Option<String>>(4)?.into();
            Ok(v)
        });
        found.ok()
    }

    /// What the script of a widget may do, in words. `None`: it has none.
    pub fn script_rights(&self, widget: &str) -> Result<Option<Vec<String>>, ProtoError> {
        let found = self.script(widget)?;
        Ok(found.map(|s| (s.wants.rights(&s.folder).iter().map(Right::text)).collect()))
    }

    /// Another one each time a script is put in.
    pub fn script_number(&self, widget: &str) -> Result<Option<i64>, ProtoError> {
        Ok(self.script(widget)?.map(|s| s.generation))
    }

    /// The user pressed a button that starts a function of the script.
    pub fn press_script(
        &mut self,
        widget: &str,
        part: &str,
        function: &str,
        values: Value,
    ) -> Result<(), ProtoError> {
        let waits = self.scripts.waits.entry(widget.to_owned()).or_default();
        if waits.presses.len() >= PRESSES_MOST {
            return Err(bad("it is still at work on what you pressed before"));
        }
        waits
            .presses
            .push((function.to_owned(), part.to_owned(), values));
        self.scripts.news.notify_one();
        Ok(())
    }

    /// "Try again". Whether it was that button.
    pub fn press_again(&mut self, widget: &str, part: &str, act: u64) -> Result<bool, ProtoError> {
        if part != AGAIN {
            return Ok(false);
        }
        let sql = "UPDATE widget_scripts SET stopped = 0, failures = 0, again = NULL
                   WHERE widget_id = ?1 AND again = ?2";
        let n = self.db().execute(sql, params![widget, act as i64]);
        if n.map_err(internal)? == 0 {
            return Err(bad("this button has changed; look at it again"));
        }
        self.scripts
            .waits
            .entry(widget.to_owned())
            .or_default()
            .at_once = true;
        self.scripts.news.notify_one();
        Ok(true)
    }
}

fn lines_of(db: &Connection, widget: &str) -> Result<Vec<(i64, String)>, ProtoError> {
    let sql = "SELECT id, key FROM allowed WHERE kind IN ('fetch', 'run', 'key')
               AND json_extract(key, '$[1]') = ?1";
    (db.prepare_cached(sql))
        .and_then(|mut s| {
            let both = |r: &Row<'_>| Ok((r.get(0)?, r.get(1)?));
            s.query_map([widget], both)?.collect()
        })
        .map_err(internal)
}

// --- What starts them ---

/// What waits to be told to scripts, and what runs. Nothing of it outlives the server.
#[derive(Default)]
pub struct Desk {
    waits: HashMap<String, Waits>,
    running: HashSet<String>,
    last: HashMap<String, Instant>,
    /// Pull requests as they were, to tell what has changed.
    pulls: HashMap<ThreadId, PrInfo>,
    news: Arc<Notify>,
}

#[derive(Default)]
struct Waits {
    events: Vec<Value>,
    /// Function, button, and what was entered for it.
    presses: Vec<(String, String, Value)>,
    at_once: bool,
    tell: Vec<oneshot::Sender<Result<(), String>>>,
}

/// What of an event scripts can hear.
pub struct News {
    thread: ThreadId,
    what: What,
}

enum What {
    Named(&'static str, Value),
    Pull(Option<PrInfo>),
}

impl News {
    pub fn of(event: &Event) -> Option<Self> {
        let none = || json!({});
        let (thread, name, more) = match event {
            Event::TurnStarted { thread_id, .. } => (thread_id, "turn.started", none()),
            Event::TurnCompleted { thread_id, ok, .. } => {
                (thread_id, "turn.ended", json!({"ok": ok}))
            }
            Event::ThreadCreated(t) => (&t.id, "thread.created", none()),
            Event::ApprovalRequested { thread_id, .. } => (thread_id, "thread.asks", none()),
            Event::QueueChanged { thread_id, prompts } => {
                (thread_id, "queue.changed", json!({"queued": prompts.len()}))
            }
            Event::GoalChanged { thread_id, .. } => (thread_id, "goal.changed", none()),
            Event::PlanUpdated { thread_id, entries } => {
                let done = bunshn_protocol::PlanStatus::Completed;
                let done = entries.iter().filter(|e| e.status == done).count();
                let more = json!({"done": done, "total": entries.len()});
                (thread_id, "plan.changed", more)
            }
            Event::TurnCheckpointed { thread_id, .. } | Event::FilesReverted { thread_id, .. } => {
                (thread_id, "files.changed", none())
            }
            Event::GitStatusChanged { thread_id, .. } => (thread_id, "git.changed", none()),
            Event::ThreadUpdated(t) => {
                return Some(Self {
                    thread: t.id.clone(),
                    what: What::Pull(t.pr.clone()),
                });
            }
            _ => return None,
        };
        Some(Self {
            thread: thread.clone(),
            what: What::Named(name, more),
        })
    }
}

struct Listener {
    widget: String,
    kind: String,
    of: String,
    starts: String,
}

impl Listener {
    fn hears(&self, name: &str, thread: &ThreadId, project: Option<&str>) -> bool {
        let here = match &*self.kind {
            "thread" => self.of == thread.0,
            _ => Some(&*self.of) == project,
        };
        here && self.starts.contains(&format!("{name:?}"))
    }
}

/// A run that is due.
struct Job {
    script: Kept,
    function: String,
    event: Value,
    tell: Vec<oneshot::Sender<Result<(), String>>>,
}

impl Store {
    fn listeners(&self) -> Result<Vec<Listener>, ProtoError> {
        let sql = "SELECT s.widget_id, w.scope, w.scope_id, s.starts FROM widget_scripts s
                   JOIN widgets w ON w.id = s.widget_id
                   WHERE s.stopped = 0 AND w.off = 0 AND s.starts != '[]'";
        (self.db().prepare_cached(sql))
            .and_then(|mut s| {
                let it = |r: &Row<'_>| {
                    Ok(Listener {
                        widget: r.get(0)?,
                        kind: r.get(1)?,
                        of: r.get(2)?,
                        starts: r.get(3)?,
                    })
                };
                s.query_map([], it)?.collect()
            })
            .map_err(internal)
    }

    /// Whose widgets hear of `thread`. None do of a side chat: that one is between the user and the
    /// agents in there.
    fn project_of(&self, thread: &ThreadId) -> Option<String> {
        let sql = "WITH RECURSIVE up(id, parent, origin) AS (
                       SELECT id, parent_id, origin FROM threads WHERE id = ?1 UNION
                       SELECT t.id, t.parent_id, t.origin FROM threads t JOIN up ON t.id = up.parent)
                   SELECT project_id FROM threads WHERE id = ?1
                       AND NOT EXISTS (SELECT 1 FROM up WHERE origin = ?2)";
        let side = crate::store::origin_to_i(bunshn_protocol::ThreadOrigin::Side);
        let found = self.db().prepare_cached(sql);
        found
            .and_then(|mut s| s.query_row(params![thread.0, side], |r| r.get(0)))
            .ok()
    }

    /// Threads with a pull request that a script wants to hear about, also while no app is open.
    pub fn pulls_for_scripts(&self, threads: &[bunshn_protocol::Thread]) -> HashSet<ThreadId> {
        let all = self.listeners().unwrap_or_default();
        let heard = |t: &&bunshn_protocol::Thread| {
            let project = self.project_of(&t.id);
            let hears = |l: &Listener| {
                let names = ["pull.changed", "check.failed"];
                names.iter().any(|n| l.hears(n, &t.id, project.as_deref()))
            };
            all.iter().any(hears)
        };
        threads.iter().filter(heard).map(|t| t.id.clone()).collect()
    }

    pub fn scripts_hear(&mut self, news: Vec<News>) -> Result<(), ProtoError> {
        let mut named = Vec::new();
        for n in news {
            match n.what {
                What::Named(name, more) => named.push((n.thread, name, more)),
                What::Pull(now) => {
                    let before = match &now {
                        Some(pr) => self.scripts.pulls.insert(n.thread.clone(), pr.clone()),
                        None => self.scripts.pulls.remove(&n.thread),
                    };
                    if now == before {
                        continue;
                    }
                    let failed = |p: &Option<PrInfo>| {
                        let checks = p.as_ref().and_then(|p| p.checks);
                        checks.map_or(0, |c| c.failed)
                    };
                    if failed(&now) > failed(&before) {
                        let more = json!({"failed": failed(&now)});
                        named.push((n.thread.clone(), "check.failed", more));
                    }
                    named.push((
                        n.thread,
                        "pull.changed",
                        json!({"pull": pull(now.as_ref())}),
                    ));
                }
            }
        }
        if named.is_empty() {
            return Ok(());
        }
        let all = self.listeners()?;
        if all.is_empty() {
            return Ok(());
        }
        for (thread, name, more) in named {
            let project = self.project_of(&thread);
            for l in all
                .iter()
                .filter(|l| l.hears(name, &thread, project.as_deref()))
            {
                let mut event = more.clone();
                event["name"] = name.into();
                event["thread"] = thread.0.clone().into();
                let events = &mut self
                    .scripts
                    .waits
                    .entry(l.widget.clone())
                    .or_default()
                    .events;
                // The last of a kind says what is so now.
                events.retain(|e| e["name"] != event["name"] || e["thread"] != event["thread"]);
                if events.len() >= EVENTS_MOST {
                    events.remove(0);
                }
                events.push(event);
                self.scripts.news.notify_one();
            }
        }
        Ok(())
    }

    /// A thread is settled, or open again.
    pub fn scripts_look(&self) {
        self.scripts.news.notify_one();
    }

    /// The scripts to run now, and when to look again.
    fn scripts_due(&mut self) -> Result<(Vec<Job>, Option<Duration>), ProtoError> {
        let (now, clock) = (Instant::now(), now_ms());
        let sql = "SELECT s.widget_id, s.next FROM widget_scripts s
                   JOIN widgets w ON w.id = s.widget_id WHERE s.stopped = 0 AND w.off = 0";
        let on: HashMap<String, Option<i64>> = (self.db().prepare_cached(sql))
            .and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect())
            .map_err(internal)?;
        self.scripts.last.retain(|_, at| at.elapsed() < GAP);
        // What waits for one that is gone, stopped or off is told that by `tell` being dropped.
        self.scripts.waits.retain(|id, _| on.contains_key(id));
        let (mut jobs, mut wake) = (Vec::new(), None::<Duration>);
        let mut sooner = |at: Duration| wake = Some(wake.map_or(at, |w| w.min(at)));
        for (id, next) in on {
            if self.scripts.running.contains(&id) {
                continue;
            }
            let ticks = next.is_some_and(|n| n <= clock);
            if let Some(n) = next.filter(|_| !ticks) {
                sooner(Duration::from_millis((n - clock) as u64));
            }
            let held = self
                .scripts
                .last
                .get(&id)
                .map(|at| GAP.saturating_sub(now - *at));
            let waits = self.scripts.waits.get_mut(&id);
            let (at_once, press) = match waits {
                Some(w) if !w.presses.is_empty() && !w.at_once => (true, Some(w.presses.remove(0))),
                Some(w) => (w.at_once, None),
                None => (false, None),
            };
            let told = self
                .scripts
                .waits
                .get(&id)
                .is_some_and(|w| !w.events.is_empty());
            if !at_once && !ticks {
                match held {
                    _ if !told => continue,
                    Some(held) if !held.is_zero() => {
                        sooner(held);
                        continue;
                    }
                    _ => {}
                }
            }
            let Some(script) = self.script(&id)? else {
                continue;
            };
            let job = match press {
                // What else waits goes on waiting.
                Some((function, part, values)) => Job {
                    script,
                    function,
                    event: json!({"name": "widget.pressed", "button": part, "values": values}),
                    tell: Vec::new(),
                },
                None => {
                    let waits = self.scripts.waits.remove(&id).unwrap_or_default();
                    let presses = waits.presses;
                    if !presses.is_empty() {
                        let back = self.scripts.waits.entry(id.clone()).or_default();
                        back.presses = presses;
                    }
                    let mut event =
                        waits.events.last().cloned().unwrap_or_else(
                            || json!({"name": if ticks { "clock" } else { "start" }}),
                        );
                    event["events"] = waits.events.into();
                    if let Some(every) = script.every {
                        let sql = "UPDATE widget_scripts SET next = ?2 WHERE widget_id = ?1";
                        let next = clock + every * 60_000;
                        self.db()
                            .execute(sql, params![id, next])
                            .map_err(internal)?;
                        sooner(Duration::from_millis((every * 60_000) as u64));
                    }
                    Job {
                        script,
                        function: "update".into(),
                        event,
                        tell: waits.tell,
                    }
                }
            };
            self.scripts.running.insert(id);
            jobs.push(job);
        }
        Ok((jobs, wake))
    }

    /// A run has ended: take in what it made, or say what is wrong.
    fn script_ran(&mut self, script: &Kept, ran: Result<Vec<Value>, Ended>) -> Result<(), String> {
        let id = &script.widget;
        self.scripts.running.remove(id);
        self.scripts.last.insert(id.clone(), Instant::now());
        self.scripts.news.notify_one();
        let now = self.script(id).map_err(|e| e.message)?;
        // Another one is in its place, or none.
        let Some(now) = now.filter(|s| s.generation == script.generation) else {
            return Err("it was replaced meanwhile".into());
        };
        // Also where it was lost in the middle, whatever the script made of that.
        let ran = match self.script_reaches(id, &script.maker) {
            true => ran,
            false => Err(Ended::NoAccess),
        };
        let (why, stop, again) = match ran {
            Ok(out) => match self.script_made(script, out) {
                Ok(()) => return Ok(()),
                Err(why) => (why, false, true),
            },
            Err(Ended::Script(Stopped::Stuck)) => (Stopped::Stuck.to_string(), true, false),
            Err(Ended::Script(why)) => (why.to_string(), false, true),
            Err(Ended::NoRight(why)) => (why, true, false),
            Err(Ended::NoAccess) => (NO_ACCESS.into(), true, true),
        };
        // The agent hears of it, as does whoever is asked for help with the widget, and what went
        // wrong can be a website's words.
        let web = !script.wants.rights("").is_empty();
        if web {
            self.mark_web(&script.maker).map_err(|e| e.message)?;
        }
        let mut why = why;
        crate::shared::clean_text(&mut why, &self.shared_secrets());
        let why = fit(&why, 400).unwrap_or_else(|| "the script failed".into());
        let failures = now.failures + 1;
        let tired = !stop && failures >= FAILURES;
        let stop = stop || tired;
        let sql = "SELECT ok_at FROM widget_scripts WHERE widget_id = ?1";
        let ok_at = (self.db()).query_row(sql, [id], |r| r.get::<_, Option<i64>>(0));
        // How old what it still shows is.
        let since = ok_at.ok().flatten().and_then(crate::store::clock_time);
        let at = since.map(|(at, _)| at);
        let after = at.as_ref().map(|at| format!(" (not updated since {at})"));
        let age = at.map(|at| format!("Not updated since {at}. "));
        let text = match (tired, stop) {
            (true, _) => format!(
                "Stopped after {failures} failures in a row. {}{why}",
                age.unwrap_or_default()
            ),
            (_, true) => format!("Stopped: {why}{}", after.unwrap_or_default()),
            _ => match age {
                Some(age) => format!("{age}{why}"),
                None => format!("Not up to date: {why}"),
            },
        };
        let said = self.script_trouble(id, failures, stop, again, &text, web);
        said.map_err(|e| e.message)?;
        Err(why)
    }

    fn script_trouble(
        &mut self,
        widget: &str,
        failures: i64,
        stop: bool,
        again: bool,
        text: &str,
        web: bool,
    ) -> Result<(), ProtoError> {
        let again = again.then(|| widgets::next(self.db())).transpose()?;
        let ask = widgets::next(self.db())?;
        let sql = "UPDATE widget_scripts SET failures = ?2, stopped = ?3, trouble = ?4, again = ?5,
                   ask = ?6 WHERE widget_id = ?1";
        let again = again.map(|n| n as i64);
        let its = params![widget, failures, stop, text, again, ask as i64];
        self.db().execute(sql, its).map_err(internal)?;
        self.widget_changed(widget, web)
    }

    fn script_made(&mut self, script: &Kept, out: Vec<Value>) -> Result<(), String> {
        let why = |e: ProtoError| e.message;
        let mut out = out.into_iter();
        let content = match out.next().unwrap_or_default() {
            Value::Null => None,
            content => Some(whole(content)),
        };
        let state = out.next().filter(|s| !s.is_null());
        let state = state.as_ref().unwrap_or(&script.state).to_string();
        if state.len() > STATE_MAX {
            return Err(format!(
                "its state is {} bytes; at most {STATE_MAX}",
                state.len()
            ));
        }
        let me = Scope::of(self, &script.maker).map_err(|_| "the chat that made it is gone")?;
        for (id, o) in content.iter().flat_map(form::pressed) {
            let command = o["do"]["command"].as_str();
            if command.is_some_and(|c| !script.wants.run.contains(c)) {
                return Err(format!(
                    "{id}: a command of a button has to be in script.run too"
                ));
            }
        }
        // What it read there can be anyone's.
        let web = !script.wants.fetch.is_empty() || !script.wants.run.is_empty();
        self.widget_made(&me, &script.widget, content, web)
            .map_err(why)?;
        let sql =
            "UPDATE widget_scripts SET state = ?2, failures = 0, trouble = NULL, again = NULL,
                   ask = NULL, ok_at = ?3 WHERE widget_id = ?1";
        let its = params![script.widget, state, crate::store::now_ms()];
        let done = self.db().execute(sql, its);
        done.map(drop).map_err(|e| e.to_string())
    }
}

fn pull(pr: Option<&PrInfo>) -> Value {
    let Some(pr) = pr else { return Value::Null };
    let state = match pr.state {
        PrState::Open => "open",
        PrState::Merged => "merged",
        PrState::Closed => "closed",
    };
    let checks = pr
        .checks
        .map(|c| json!({"failed": c.failed, "running": c.running, "passed": c.passed}));
    json!({"url": pr.url, "number": pr.number, "state": state, "checks": checks})
}

// --- Running them ---

enum Ended {
    Script(Stopped),
    /// The user has taken something back.
    NoRight(String),
    /// Its maker may not reach the project of the widget any more.
    NoAccess,
}

const NO_ACCESS: &str = "the agent that made it can no longer use this project's threads. You can \
change that under Details in its chat";

/// What one run may do.
struct Mine {
    store: Arc<Mutex<Store>>,
    widget: String,
    generation: i64,
    maker: ThreadId,
    folder: String,
}

impl Gate for Mine {
    fn may(&self, kind: &str, what: &str, at: Option<&str>) -> Result<(), String> {
        let st = lock(&self.store);
        let now = st.script(&self.widget).map_err(|e| e.message)?;
        if now.is_none_or(|s| s.generation != self.generation) {
            return Err("this script was replaced".into());
        }
        if !st.script_reaches(&self.widget, &self.maker) {
            return Err(NO_ACCESS.into());
        }
        let kind = ["fetch", "run", "key"].into_iter().find(|k| *k == kind);
        let right = Right {
            kind: kind.ok_or("there is no such right")?,
            what: what.to_owned(),
            at: at.map(str::to_owned),
        };
        match st.has_right(&self.widget, &self.maker, &right) {
            true => Ok(()),
            false => Err(format!(
                "this script may not do that: {}. Name it in script.fetch, script.run or script.keys",
                right.text()
            )),
        }
    }

    fn key(&self, name: &str, host: &str) -> Result<String, String> {
        self.may("key", name, Some(host))?;
        let value = lock(&self.store).key_value(name, host);
        value.ok_or_else(|| format!("the key {name} cannot be read on this computer now"))
    }

    fn secrets(&self) -> Vec<String> {
        lock(&self.store).shared_secrets()
    }
}

struct Calls(Arc<Mine>);

impl Host for Calls {
    fn names(&self) -> &'static [&'static str] {
        &["fetch", "run", "threads"]
    }

    fn call(&self, name: &'static str, args: Vec<Value>) -> Answer {
        let mine = self.0.clone();
        Box::pin(async move {
            match name {
                "fetch" => reach::fetch(&args, &*mine).await,
                "run" => {
                    let mut out = reach::run(&args, &mine.folder, &*mine).await?;
                    let secrets = lock(&mine.store).shared_secrets();
                    crate::shared::clean(&mut out, &secrets);
                    Ok(out)
                }
                _ => mine.threads(),
            }
        })
    }
}

impl Mine {
    /// The thread of the widget, or the open ones of its project.
    fn threads(&self) -> Result<Value, String> {
        let st = lock(&self.store);
        let w = st.widget_about(&self.widget).map_err(|e| e.message)?;
        if !st.script_reaches(&self.widget, &self.maker) {
            return Err(NO_ACCESS.into());
        }
        let me = Scope::of(&st, &self.maker)?;
        let mut all = st.threads().map_err(|e| e.message)?;
        all.retain(|t| match &*w.scope.kind {
            "thread" => t.id.0 == w.scope.id,
            _ => {
                let open = !t.archived && t.settled_at.is_none();
                t.project_id.0 == w.scope.id && open && me.sees(t)
            }
        });
        let one = |t: &bunshn_protocol::Thread| {
            let status = match t.status {
                ThreadStatus::Idle => "idle",
                ThreadStatus::Working => "working",
                ThreadStatus::NeedsYou => "needs you",
            };
            json!({"id": t.id.0, "title": t.title, "status": status, "pull": pull(t.pr.as_ref())})
        };
        Ok(all.iter().map(one).collect())
    }
}

/// Run what is due, and sleep until something is.
pub async fn tend(core: Arc<Core>) {
    let mut stop = core.auto.stop_signal();
    let news = {
        let mut st = lock(&core.store);
        let threads = st.threads().unwrap_or_default();
        let pulls = threads.into_iter().filter_map(|t| Some((t.id, t.pr?)));
        st.scripts.pulls = pulls.collect();
        st.scripts.news.clone()
    };
    loop {
        let due = lock(&core.store).scripts_due();
        let (jobs, wake) = due.unwrap_or_else(|e| {
            eprintln!("scripts: {}", e.message);
            (Vec::new(), Some(Duration::from_secs(60)))
        });
        for job in jobs {
            tokio::spawn(one(core.store.clone(), job));
        }
        let sleep = async {
            match wake {
                Some(wake) => tokio::time::sleep(wake).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = stop.changed() => return,
            () = news.notified() => {}
            () = sleep => {}
        }
    }
}

async fn one(store: Arc<Mutex<Store>>, job: Job) {
    let Ok(place) = PLACES.acquire().await else {
        return;
    };
    let ran = ran(&store, &job, place).await;
    let done = lock(&store).script_ran(&job.script, ran);
    for tell in job.tell {
        let _ = tell.send(done.clone());
    }
}

async fn ran(
    store: &Arc<Mutex<Store>>,
    job: &Job,
    place: SemaphorePermit<'static>,
) -> Result<Vec<Value>, Ended> {
    let s = &job.script;
    let gone: Vec<String> = {
        let st = lock(store);
        if !st.script_reaches(&s.widget, &s.maker) {
            return Err(Ended::NoAccess);
        }
        let all = s.wants.rights(&s.folder).into_iter();
        let gone = all.filter(|r| !st.has_right(&s.widget, &s.maker, r));
        gone.map(|r| r.text()).collect()
    };
    if !gone.is_empty() {
        let gone = gone.join(", ");
        return Err(Ended::NoRight(format!(
            "you took back what it needs ({gone}). Its agent can ask you for it again"
        )));
    }
    let mine = Mine {
        store: store.clone(),
        widget: s.widget.clone(),
        generation: s.generation,
        maker: s.maker.clone(),
        folder: s.folder.clone(),
    };
    let host = Arc::new(Calls(Arc::new(mine)));
    let args = vec![job.event.clone(), s.state.clone()];
    let ran = luau::run(
        s.code.clone(),
        Some(job.function.clone()),
        args,
        host,
        LIMITS,
        place,
    );
    ran.await.map_err(Ended::Script)
}

/// For `widget_list`: what a script is made of.
pub fn about() -> Value {
    let about = |(name, when, has): &(&str, &str, &str)| {
        let has = if has.is_empty() {
            String::new()
        } else {
            format!("; event has {has}")
        };
        ((*name).to_owned(), Value::from(format!("{when}{has}")))
    };
    let events: Map<String, Value> = EVENTS.iter().map(about).collect();
    json!({
        "events": events,
        "functions": {
            "fetch(url, {method, headers, body, json})": "https only; returns {status, ok, text, json}; over 256 KB read text with json.decode. A key is written {key:Name} in the value of a header, and only Bunshn sees it",
            "run(command)": "one of script.run, letter for letter; returns {ok, code, out, err}",
            "threads()": "the widget's thread, or the open ones of its project: {id, title, status, pull}",
            "json.encode, json.decode": "",
        },
        "event": "event.name is one of these, clock, start or widget.pressed; event.thread; event.events has all since the last run",
        "buttons": "{\"action\": \"script\", \"fn\": \"refresh\"} calls that global function of the script like update; event.values has what the choices and switches of its takes stand at, by id. {\"action\": \"run\", \"command\": ...} runs a command in the thread's terminal. The user is asked first, and Bunshn writes their labels",
        "limits": "16 MB, 1 s of computing, 60 s in all, 50 calls. After 3 failures in a row it stops. With keys the user is asked again each time the code changes",
    })
}

#[cfg(test)]
#[path = "widget_script_tests.rs"]
mod tests;
