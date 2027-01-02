//! Bunshn's own widgets that say how a chat stands: what works below it, its context, cost, tools,
//! files and automations. They are made of the same parts as an agent's, and only for threads that
//! an app looks at. What a button does is a request that every client can send (`Core::press`).

use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use bunshn_client::{
    automations::trigger_text,
    choices::{mode_label, mode_note},
    limits::{self, Level, Model, OLD, Reading, Ring},
    widgets as form,
    words::{cost, shorten_cmd, tokens},
    workers::{self, Call, Of, State, Turn, Work, Worker},
};
use bunshn_protocol::{
    AgentAccess, AutomationTarget, COMPACT, CONTEXT_CLEARED, DiffScope, EphemeralEvent, GitStatus,
    ModelInfo, ProtoError, Provider, Request, Response, Run, Stash, Thread, ThreadId, ThreadStatus,
    ToolServer, ToolServerState, TurnId, TurnInfo, Workspace,
};
use rusqlite::{OptionalExtension as _, params};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    Core, checkpoint,
    pull_widget::{Doing, button},
    store::{Store, bad, internal, lock, now_ms, provider_name},
    widgets::Source,
};

/// Finished workers that are in sight; the others are folded.
const FINISHED: usize = 5;
/// Files and notes that are in sight.
const FEW: usize = 5;
/// Turns that have a column.
const TURNS: usize = 32;
/// The helpers that are looked at, the latest.
const HELPERS: usize = 50;
/// Threads of which something is kept in memory.
const KEPT: usize = 64;

/// What the widgets say that is not in the database, of threads that apps look at.
#[derive(Default)]
pub(crate) struct Sides {
    of: HashMap<ThreadId, Side>,
    /// Commands, which are there without an app too.
    runs: HashMap<ThreadId, Vec<Run>>,
    /// Why the last turn of a thread did not end well, since the server started.
    errors: HashMap<ThreadId, String>,
    /// What each harness runs when no model is picked.
    defaults: Vec<(Provider, ModelInfo)>,
    /// Calls of helpers that have not returned.
    helpers: HashSet<String>,
    /// There may be something to look up.
    news: Arc<Notify>,
}

#[derive(Default)]
struct Side {
    /// The notes that the agent knows, each with its title. Looking them up asks the disk for their
    /// files, so it is done once for a turn.
    notes: RefCell<Option<Vec<(String, String)>>>,
    git: Option<GitStatus>,
    git_asked: bool,
    tools: Vec<ToolServer>,
    /// To be asked for, and whether the agent may be started for it.
    tools_due: Option<bool>,
    /// The agent starts to tell them.
    starting: bool,
    /// Why it did not.
    tools_error: Option<String>,
    /// What the last turn changed, once that is looked up.
    changes: Option<(TurnId, Vec<Changed>)>,
}

/// A file, and how many lines came and went.
type Changed = (String, u32, u32);

/// What is to be looked up outside the store.
enum Job {
    Git(ThreadId),
    Tools(ThreadId, bool),
    Changes(ThreadId, TurnId),
}

fn said(text: &str, max: usize) -> String {
    form::fit(text, max).unwrap_or_else(|| "\u{2026}".into())
}

fn many(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn list(rows: Vec<Value>) -> Value {
    json!({"part": "list", "rows": rows})
}

fn text(text: &str) -> Value {
    json!({"part": "text", "text": said(text, 300)})
}

fn fact(name: &str, value: &str) -> Value {
    json!({"name": name, "value": said(value, 300)})
}

fn open(what: &str, which: &str) -> Value {
    json!({"action": "open", what: which})
}

fn tool_button(id: &str, label: &str, tool: &str) -> Value {
    json!({"part": "button", "id": id, "label": label, "do": open("tool", tool)})
}

/// A command of Bunshn's own, with what it does and why it cannot be done now.
fn does(id: &str, label: &str, name: &str, note: &str, off: Option<&str>) -> Value {
    let mut out = button(id, label, name, json!({}));
    out["note"] = note.into();
    if let Some(off) = off {
        out["disabled"] = off.into();
    }
    out
}

fn content(source: Source, fact: String, parts: Vec<Value>) -> Value {
    let mut out = json!({
        "title": {"text": source.title()},
        "icon": source.icon(),
        "parts": parts,
    });
    if let Some(fact) = form::fit(&fact, 40) {
        out["fact"] = fact.into();
    }
    out
}

/// `~` for the home folder: no name of the user's in it.
fn short_path(path: &str) -> String {
    let home = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME"));
    let home = home.unwrap_or_default();
    let rest = path.get(home.len()..).filter(|rest| {
        let same = |a: &str, b: &str| {
            a.replace('\\', "/").to_lowercase() == b.replace('\\', "/").to_lowercase()
        };
        !home.is_empty()
            && path.get(..home.len()).is_some_and(|p| same(p, &home))
            && (rest.is_empty() || rest.starts_with(['/', '\\']))
    });
    rest.map_or_else(|| path.to_owned(), |rest| format!("~{rest}"))
}

// --- Threads ---

fn worker_row(w: &Worker, unread: bool) -> Value {
    let (id, what, which) = match &w.of {
        Of::Thread(t) => (format!("t-{}", t.0), "thread", t.0.clone()),
        Of::Helper(call) => (format!("h-{call}"), "helper", call.clone()),
        Of::Command(run) => (format!("r-{run}"), "run", run.to_string()),
    };
    let state = match w.state {
        State::Working => "working",
        State::NeedsYou => "warning",
        State::Below => "current",
        State::Done => "done",
        State::Failed => "failed",
        State::Stopped => "skipped",
        State::Ended => "none",
    };
    let mut note: Vec<String> = Vec::new();
    match w.state {
        State::NeedsYou => note.push("needs you".into()),
        _ if unread => note.push("new".into()),
        _ => {}
    }
    if w.thread().is_none() {
        note.push(w.kind().word().to_lowercase());
    }
    note.extend(w.apart.iter().cloned());
    if matches!(w.state, State::Failed | State::Below) {
        note.extend(Some(w.line.clone()).filter(|l| !l.is_empty()));
    }
    let mut row = json!({
        "id": said(&id, 64), "title": said(&w.title, 300), "state": state,
        "do": open(what, &said(&which, 2000)),
    });
    if let Some(note) = form::fit(&note.join(" \u{b7} "), 120) {
        row["note"] = note.into();
    }
    // How long it works, or how long ago that was over.
    let since = if w.state.over() { w.ended } else { w.began };
    if let Some(since) = since.filter(|at| form::is_time(*at)) {
        row["since"] = since.into();
    }
    row
}

fn threads(work: &Work, unread: impl Fn(&ThreadId) -> bool) -> Value {
    let row = |(_, w): &(usize, Worker)| {
        let news = w.state.over() && w.thread().is_some_and(&unread);
        worker_row(w, news)
    };
    let (shown, older) = work
        .rows
        .split_at((work.going + FINISHED).min(work.rows.len()));
    let mut parts = Vec::new();
    if !shown.is_empty() {
        let most = if older.is_empty() { 480 } else { 240 };
        parts.push(list(cut(shown.iter().map(row).collect(), most)));
    }
    if !older.is_empty() {
        let rows = cut(older.iter().map(row).collect(), 200);
        parts.push(json!({
            "part": "group", "title": format!("{} more finished", older.len()), "folded": true,
            "parts": [list(rows)],
        }));
    }
    let mut out = content(Source::Threads, work.headline(), parts);
    out["fact_always"] = true.into();
    out
}

/// At most so many rows, and not more than half of what a widget can hold.
fn cut(mut rows: Vec<Value>, most: usize) -> Vec<Value> {
    let (mut bytes, mut fits) = (0, 0);
    for row in rows.iter().take(most) {
        bytes += row.to_string().len() + 1;
        if bytes > form::MAX_BYTES / 2 - 4096 {
            break;
        }
        fits += 1;
    }
    let left = rows.len() - fits;
    rows.truncate(fits);
    if left > 0 {
        rows.push(json!({"title": format!("{left} more")}));
    }
    rows
}

// --- Usage ---

fn usage(t: &Thread, turns: &[TurnInfo], model: &Model, read: Option<&Reading>) -> Value {
    let used: Vec<_> = (turns.iter().enumerate())
        .filter_map(|(i, t)| Some((i + 1, t.usage.as_ref()?, t.ok == Some(false))))
        .collect();
    let (mut parts, mut facts) = (Vec::new(), Vec::new());
    if !used.is_empty() {
        let sum = used.iter().fold((0, 0, 0.), |(i, o, c), (_, u, _)| {
            (i + u.input_tokens, o + u.output_tokens, c + u.cost_usd)
        });
        facts.push(cost(sum.2));
        let all = format!("{} in {}", cost(sum.2), many(used.len(), "turn"));
        let io = format!("{} in \u{b7} {} out", tokens(sum.0), tokens(sum.1));
        parts.push(json!({"part": "facts", "rows": [fact("Cost", &all), fact("Tokens", &io)]}));
        let shown = &used[used.len().saturating_sub(TURNS)..];
        let column = |(n, u, failed): &(usize, &bunshn_protocol::Usage, bool)| {
            let (i, o) = (tokens(u.input_tokens), tokens(u.output_tokens));
            let title = format!(
                "Turn {n} \u{b7} {} \u{b7} in {i} \u{b7} out {o}",
                cost(u.cost_usd)
            );
            // What a harness says can be no number at all.
            let value = if u.cost_usd.is_finite() {
                u.cost_usd.max(0.)
            } else {
                0.
            };
            let state = if *failed { "failed" } else { "none" };
            json!({"title": title, "value": value, "state": state})
        };
        let turn = |at: Option<&(usize, &bunshn_protocol::Usage, bool)>| {
            format!("Turn {}", at.map_or(1, |s| s.0))
        };
        parts.push(json!({
            "part": "columns", "title": "Cost of each turn",
            "from": turn(shown.first()), "to": turn(shown.last()),
            "rows": shown.iter().map(column).collect::<Vec<_>>(),
        }));
    }
    let now = now_ms();
    let ring = limits::ring(read, t.provider, *model, true, now);
    if let Ring::Limit(w) = &ring {
        facts.push(format!("{} {}", w.short, limits::percent(w)));
    }
    let plan = read.and_then(|r| r.limits.plan.as_deref()).map(|plan| {
        let mut c = plan.chars();
        let first = c.next().map(char::to_uppercase).into_iter().flatten();
        format!("{} plan", first.chain(c).collect::<String>())
    });
    let plan = plan.unwrap_or_else(|| provider_name(t.provider).to_owned());
    let mut head = json!({"title": said(&plan, 300)});
    if let Some(r) = read.filter(|r| r.age(now).is_some() && form::is_time(r.limits.read_at)) {
        head["note"] = "checked".into();
        head["since"] = r.limits.read_at.into();
    }
    parts.push(list(vec![head]));
    let windows = match (&ring, read) {
        (Ring::NoLimit, _) | (_, None) => &[][..],
        (_, Some(r)) => r.windows(now),
    };
    let (mut full, mut others) = (Vec::new(), Vec::<String>::new());
    for w in windows {
        let r = read.expect("it has windows");
        parts.push(limit(r, w, model, now));
        if !limits::counts(w, *model) {
            let only = w.long.split_once(", ").map_or(&*w.long, |(_, m)| m);
            let text = format!("{only} does not count for this thread.");
            if !others.contains(&text) {
                others.push(text);
            }
        } else if let Some(at) = w.full_at.filter(|at| *at > now && form::is_time(*at)) {
            let title = said(&format!("{} is full at this pace", w.long), 300);
            full.push(json!({"title": title, "state": "warning", "until": at}));
        }
    }
    if !full.is_empty() {
        parts.push(list(full));
    }
    parts.extend(others.iter().map(|o| text(o)));
    match &ring {
        Ring::NoLimit => parts.push(text("An API key or your own provider: no plan limit.")),
        Ring::Unknown(why) => {
            parts.push(text(why));
            let note = "Ask the harness what is used of the plan";
            parts.push(does("limits", "Try again", "refresh-limits", note, None));
        }
        Ring::Limit(_) => {}
    }
    parts.push(tool_button("accounts", "All accounts", "limits"));
    content(Source::Usage, facts.join(" \u{b7} "), parts)
}

/// How much of one limit is used.
fn limit(r: &Reading, w: &bunshn_protocol::LimitWindow, model: &Model, now: i64) -> Value {
    // Reset since it was read: the number is history.
    let gone = r.passed(w, now);
    let value = match (gone, w.full) {
        (true, _) => 0.,
        (_, true) => 100.,
        _ => (f64::from(w.used) / 10.).min(100.),
    };
    let state = match limits::level(w) {
        _ if gone || !limits::counts(w, *model) => "skipped",
        Level::Calm => "none",
        Level::High => "warning",
        Level::Critical => "failed",
    };
    let note = if gone {
        "reset".to_owned()
    } else {
        limits::percent(w)
    };
    let mut out = json!({
        "part": "progress", "title": said(&w.long, 120), "value": value, "note": note,
        "state": state,
    });
    if let Some(at) = w.resets_at.filter(|at| !gone && form::is_time(*at)) {
        out["until"] = at.into();
    }
    if let Some(over) = r.elapsed(w, now).filter(|_| !gone) {
        out["mark"] = (f64::from(over) * 100.).round().into();
    }
    out
}

// --- Tools ---

fn tools(side: &Side, idle: bool) -> Value {
    let (mut rows, mut errors) = (Vec::new(), Vec::new());
    for s in &side.tools {
        let (state, note) = match s.state {
            ToolServerState::Starting => ("working", None),
            ToolServerState::Ready => ("done", s.tools.map(|n| many(n as usize, "tool"))),
            ToolServerState::SignIn => ("warning", Some("sign in needed".into())),
            ToolServerState::Off => ("skipped", Some("off".into())),
            ToolServerState::Failed => ("failed", Some("did not start".into())),
        };
        let mut row = json!({"title": said(&s.name, 300), "state": state});
        if let Some(note) = note {
            row["note"] = note.into();
        }
        rows.push(row);
        if let Some(why) = s.error.as_deref().and_then(|e| form::fit(e, 300)) {
            let why = format!("{}: {why}", said(&s.name, 100));
            errors.push(json!({"part": "notice", "state": state, "text": why}));
        }
    }
    let is = |state| side.tools.iter().filter(|s| s.state == state).count();
    let (failed, all) = (is(ToolServerState::Failed), side.tools.len());
    let fact = match (side.starting, failed, all) {
        (true, ..) => "starting".to_owned(),
        (_, 0, 0) => String::new(),
        (_, 0, _) => format!("{} ready", is(ToolServerState::Ready)),
        (_, f, n) => format!("{f} of {n} did not start"),
    };
    let mut parts = Vec::new();
    if !rows.is_empty() {
        parts.push(list(cut(rows, 200)));
    }
    errors.truncate(FEW);
    parts.extend(errors);
    if let Some(why) = &side.tools_error {
        parts.push(json!({"part": "notice", "state": "failed", "text": said(why, 300)}));
    }
    let off = match (side.starting, idle) {
        (true, _) => Some("They are starting"),
        (_, false) => Some("The agent is at work"),
        _ => None,
    };
    let note = "Start the agent's tool servers again. The conversation goes on.";
    parts.push(does("refresh", "Refresh", "refresh-tools", note, off));
    content(Source::Tools, fact, parts)
}

// --- Stashed ---

/// Whether a stash is one of the thread's checkout.
fn is_of(s: &Stash, t: &Thread) -> bool {
    s.thread_id == t.id
        || match (&s.worktree, &t.workspace) {
            (None, Workspace::Main) => true,
            (Some(at), Workspace::Worktree { path, .. }) => at == path,
            _ => false,
        }
}

fn stashed(all: &[Stash], t: &Thread) -> Value {
    let mine: Vec<&Stash> = all.iter().rev().filter(|s| is_of(s, t)).collect();
    let files: usize = mine.iter().map(|s| s.files as usize).sum();
    let mut parts = Vec::new();
    for s in mine.iter().take(20) {
        let mut row = json!({
            "id": format!("show-{}", s.id), "title": many(s.files as usize, "file"),
            "note": said(&s.branch, 120), "do": open("stash", &s.id),
        });
        if form::is_time(s.created_at) {
            row["since"] = s.created_at.into();
        }
        parts.push(list(vec![row]));
        let with = json!({"id": s.id, "thread": s.thread_id.0});
        let here = t.branch.as_ref() == Some(&s.branch);
        let label = if here {
            "Bring back"
        } else {
            "Bring back here"
        };
        let mut back = button(&format!("back-{}", s.id), label, "bring-back", with.clone());
        if !here {
            let other = format!("These files were changed on {}.", said(&s.branch, 100));
            back["warning"] = said(&other, 200).into();
        }
        parts.push(back);
        let keep = format!("keep-{}", s.id);
        parts.push(button(&keep, "Keep as a branch", "stash-branch", with));
        let says = format!(
            "Delete {} stashed on {}?\nThis cannot be undone.",
            many(s.files as usize, "file"),
            said(&s.branch, 200)
        );
        let with = json!({"id": s.id, "thread": s.thread_id.0, "says": says});
        parts.push(button(
            &format!("drop-{}", s.id),
            "Delete",
            "drop-stash",
            with,
        ));
    }
    if mine.len() > 20 {
        parts.push(text(&format!("{} more", mine.len() - 20)));
    }
    content(Source::Stashed, many(files, "file"), parts)
}

// --- Details ---

const ACCESS: [(AgentAccess, &str, &str); 4] = [
    (AgentAccess::Off, "off", "Off"),
    (
        AgentAccess::Tree,
        "tree",
        "Its sub-threads, and reads its project",
    ),
    (AgentAccess::Project, "project", "Threads in this project"),
    (AgentAccess::All, "all", "All threads"),
];

impl Store {
    /// What `source` says of `thread`.
    pub(crate) fn side_content(
        &self,
        source: Source,
        thread: &ThreadId,
    ) -> Result<Value, ProtoError> {
        let t = self.ctx(thread)?.thread;
        let none = Side::default();
        let side = self.sides.of.get(thread).unwrap_or(&none);
        Ok(match source {
            Source::Threads => {
                let all = self.threads()?;
                let work = self.work_below(&t, &all)?;
                let unread = |id: &ThreadId| {
                    let it = all.iter().find(|t| t.id == *id);
                    it.is_some_and(|t| t.unread_at.is_some())
                };
                threads(&work, unread)
            }
            Source::Context => self.context_content(&t, side)?,
            Source::Usage => {
                let given = t.model.clone().map(|id| (Some(id), None));
                let (id, name) = given
                    .or_else(|| {
                        let m = self.default_model(t.provider)?;
                        Some((Some(m.id.clone()), Some(m.name.clone())))
                    })
                    .unwrap_or_default();
                let model = Model {
                    id: id.as_deref(),
                    name: name.as_deref(),
                };
                usage(
                    &t,
                    &self.turns(thread)?,
                    &model,
                    self.reading(t.provider).as_ref(),
                )
            }
            Source::Tools => tools(side, t.status == ThreadStatus::Idle),
            Source::Details => self.details_content(&t, side)?,
            Source::Changes => self.changes_content(side, &t)?,
            Source::Stashed => stashed(&self.stashes(&t.project_id)?, &t),
            Source::Automations => self.automations_content(&t)?,
            Source::Plan | Source::Pull => return Err(internal("not one of these")),
        })
    }

    fn reading(&self, p: Provider) -> Option<Reading> {
        let read = self.limits_read.iter().find(|r| r.provider == p)?.clone();
        let now = now_ms();
        Some(Reading::new(
            bunshn_protocol::AccountLimits { now, ..read },
            now,
        ))
    }

    fn default_model(&self, p: Provider) -> Option<&ModelInfo> {
        let found = self.sides.defaults.iter().find(|d| d.0 == p);
        found.map(|d| &d.1)
    }

    /// What works below the thread, as `bunshn_client::workers` orders it.
    fn work_below(&self, top: &Thread, all: &[Thread]) -> Result<Work, ProtoError> {
        let works = workers::works_below(all);
        let projects = self.projects()?;
        let mut out = Vec::new();
        for (t, up) in workers::under(top, all) {
            let asks = workers::under(t, all).into_iter();
            let asks = asks
                .filter(|(t, _)| t.status == ThreadStatus::NeedsYou)
                .count();
            let below = (asks, works.get(&t.id).copied().unwrap_or(0));
            let apart = workers::apart(t, up, &projects, |p| provider_name(p).to_owned());
            let turn = self.last_turn(&t.id)?;
            out.push(workers::sub_thread(t, t.title.clone(), apart, turn, below));
        }
        out.extend(self.helpers_of(top)?);
        let root = self.ctx(&top.id)?.cwd;
        for r in self.sides.runs.get(&top.id).into_iter().flatten() {
            let title = match &r.action {
                Some(name) => name.clone(),
                None => shorten_cmd(&r.command, &root),
            };
            let title = title.trim().lines().next().unwrap_or_default().to_owned();
            out.push(workers::command(&top.id, r, title));
        }
        Ok(Work::new(&top.id, out))
    }

    fn last_turn(&self, thread: &ThreadId) -> Result<Turn, ProtoError> {
        let sql = "SELECT started_at, finished_at, ok FROM turns WHERE thread_id = ?1
                   ORDER BY rowid DESC LIMIT 1";
        let found: Option<(i64, Option<i64>, Option<bool>)> = self
            .db
            .prepare_cached(sql)
            .and_then(|mut s| {
                let all = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?, r.get(2)?));
                s.query_row([&thread.0], all).optional()
            })
            .map_err(internal)?;
        let Some((began, ended, ok)) = found else {
            return Ok(Turn::default());
        };
        // Why one failed is not known from before the server started.
        let error = self.sides.errors.get(thread).cloned();
        let error = error.or_else(|| Some(bunshn_client::words::UNFINISHED.to_owned()));
        Ok(Turn {
            began: Some(began),
            ended,
            known: ok.is_some(),
            error: error.filter(|_| ok == Some(false)),
            line: String::new(),
        })
    }

    fn helpers_of(&self, top: &Thread) -> Result<Vec<Worker>, ProtoError> {
        struct Row {
            id: String,
            summary: String,
            input: String,
            output: Option<String>,
            ok: Option<bool>,
            began: Option<i64>,
            ended: Option<i64>,
        }
        let rows: Vec<Row> = self
            .db
            .prepare_cached(
                "SELECT call_id, input_summary, input_json, output_excerpt, ok, started_at,
                        finished_at
                 FROM tool_calls WHERE thread_id = ?1
                     AND lower(name) IN ('task', 'agent', 'subagent')
                 ORDER BY rowid DESC LIMIT ?2",
            )
            .and_then(|mut s| {
                let row = |r: &rusqlite::Row<'_>| {
                    Ok(Row {
                        id: r.get(0)?,
                        summary: r.get(1)?,
                        input: r.get(2)?,
                        output: r.get(3)?,
                        ok: r.get(4)?,
                        began: r.get(5)?,
                        ended: r.get(6)?,
                    })
                };
                s.query_map(params![top.id.0, HELPERS as i64], row)?
                    .collect()
            })
            .map_err(internal)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let Response::Helpers(now) = self.helpers(&top.id)? else {
            return Ok(Vec::new());
        };
        let open = top.status != ThreadStatus::Idle;
        let helper = |r: &Row| {
            let call = Call {
                id: &r.id,
                summary: &r.summary,
                input_json: &r.input,
                output: r.output.as_deref().unwrap_or_default(),
                ok: r.ok,
                began: r.began.unwrap_or_default(),
                ended: r.ended,
                now: now.iter().find(|n| n.call_id == r.id),
            };
            workers::helper(&top.id, call, open)
        };
        Ok(rows.iter().map(helper).collect())
    }

    /// Whether the user cleared the conversation and wrote nothing since.
    fn is_cleared(&self, thread: &ThreadId) -> Result<bool, ProtoError> {
        let sql = "SELECT role, text FROM messages WHERE thread_id = ?1 AND (role = 0 OR text = ?2)
                   ORDER BY id DESC LIMIT 1";
        let last: Option<(i64, String)> = self
            .db
            .prepare_cached(sql)
            .and_then(|mut s| {
                let both = |r: &rusqlite::Row<'_>| Ok((r.get(0)?, r.get(1)?));
                s.query_row(params![thread.0, CONTEXT_CLEARED], both)
                    .optional()
            })
            .map_err(internal)?;
        Ok(last.is_some_and(|(role, text)| role != 0 && text == CONTEXT_CLEARED))
    }

    fn context_content(&self, t: &Thread, side: &Side) -> Result<Value, ProtoError> {
        let turns = self.turns(&t.id)?;
        if turns.is_empty() {
            return Ok(content(Source::Context, String::new(), Vec::new()));
        }
        let cleared = self.is_cleared(&t.id)?;
        let last = turns.iter().rev().find_map(|t| t.usage.as_ref());
        let last = last.filter(|_| !cleared);
        let of = last.and_then(|u| Some((u.context_used?, u.context_window.filter(|w| *w > 0)?)));
        let (mut parts, mut fact) = (Vec::new(), String::new());
        if let Some((used, window)) = of {
            let share = (used as f64 / window as f64 * 100.).min(100.);
            let state = match share {
                s if s > 85. => "failed",
                s if s > 60. => "warning",
                _ => "none",
            };
            fact = format!("{} of {}", tokens(used), tokens(window));
            parts.push(json!({"part": "progress", "title": "Used", "note": fact,
                "value": (share * 10.).round() / 10., "state": state}));
        }
        let known = side.notes.borrow().clone();
        let notes = match known {
            Some(notes) => notes,
            None => {
                let notes = match self.thread_notes(&t.id)? {
                    Response::Notes(n) => n.notes,
                    _ => Vec::new(),
                };
                let notes = notes.into_iter().map(|n| (n.id.to_string(), n.title));
                let notes: Vec<_> = notes.collect();
                side.notes.replace(Some(notes.clone()));
                notes
            }
        };
        if !notes.is_empty() {
            let mut rows: Vec<Value> = (notes.iter().take(FEW))
                .map(|(id, title)| {
                    json!({"id": format!("note-{id}"), "title": said(title, 300),
                        "do": open("note", id)})
                })
                .collect();
            if notes.len() > FEW {
                rows.push(
                    json!({"id": "notes", "title": format!("{} more", notes.len() - FEW),
                    "do": open("tool", "memory")}),
                );
            }
            parts.push(
                json!({"part": "group", "title": "Notes that the agent knows",
                "fact": notes.len().to_string(), "parts": [list(rows)]}),
            );
        }
        let off = match (t.status, cleared) {
            (ThreadStatus::Idle, false) => None,
            (ThreadStatus::Idle, true) => Some("The agent starts afresh already"),
            _ => Some("The agent is at work"),
        };
        // Grok compacts only in its own app.
        if t.provider != Provider::Grok {
            let note = "Sum up the conversation to make room";
            parts.push(does("compact", "Compact", "compact", note, off));
        }
        let note = "The agent forgets the conversation. The messages stay here.";
        parts.push(does("clear", "Clear", "clear", note, off));
        Ok(content(Source::Context, fact, parts))
    }

    /// The turn whose changes are shown.
    fn changed_turn(&self, thread: &ThreadId) -> Result<Option<TurnInfo>, ProtoError> {
        let last = self.turns(thread)?.pop();
        Ok(last.filter(|t| t.has_checkpoint && !t.reverted && t.files_changed > 0))
    }

    fn changes_content(&self, side: &Side, t: &Thread) -> Result<Value, ProtoError> {
        let Some(turn) = self.changed_turn(&t.id)? else {
            return Ok(content(Source::Changes, String::new(), Vec::new()));
        };
        let n = turn.files_changed as usize;
        let files = side.changes.as_ref().filter(|c| c.0 == turn.turn_id);
        let files = files.map_or(&[][..], |c| &c.1);
        let base = |p: &str| p.rsplit('/').next().unwrap_or(p).to_owned();
        let counts = |add: u32, gone: u32| format!("+{add} \u{2212}{gone}");
        let row = |(path, add, gone): &Changed| {
            // Files of one name are told apart by their folder.
            let twins = files.iter().filter(|f| base(&f.0) == base(path)).count();
            let name = if twins > 1 { path.clone() } else { base(path) };
            json!({"title": said(&name, 300), "note": counts(*add, *gone)})
        };
        let mut rows: Vec<Value> = files.iter().take(FEW).map(row).collect();
        if rows.is_empty() {
            let note = counts(turn.additions, turn.deletions);
            rows.push(json!({"title": many(n, "file"), "note": note}));
        } else if n > rows.len() {
            rows.push(json!({"title": format!("{} more", n - rows.len())}));
        }
        let show = json!({"part": "button", "id": "diff", "label": "View diff",
            "do": open("turn", &turn.turn_id.0)});
        Ok(content(
            Source::Changes,
            many(n, "file"),
            vec![list(rows), show],
        ))
    }

    fn automations_content(&self, t: &Thread) -> Result<Value, ProtoError> {
        let all = self.automations()?;
        let here = |id: &ThreadId| *id == t.id;
        let mine = all.iter().filter(|a| match &a.target {
            AutomationTarget::Thread(id) | AutomationTarget::NewChild(id) => here(id),
            AutomationTarget::NewThread => false,
        });
        let name = |id: &ThreadId| match here(id) {
            true => "it".to_owned(),
            false => match self.ctx(id) {
                Ok(c) => format!("\u{201c}{}\u{201d}", c.thread.title),
                Err(_) => "a deleted thread".to_owned(),
            },
        };
        let row = |(i, a): (usize, &bunshn_protocol::Automation)| {
            let title = format!("{}: {}", trigger_text(&a.trigger, name), a.name);
            let (state, note) = match (&a.last_error, a.enabled) {
                (_, false) => ("skipped", Some("off".to_owned())),
                (Some(why), _) => ("failed", form::fit(why, 120)),
                _ => ("none", None),
            };
            let mut row = json!({"id": format!("a{i}"), "title": said(&title, 300), "state": state,
                "do": open("tool", "automations")});
            if let Some(note) = note {
                row["note"] = note.into();
            }
            if let Some(next) = a.next_run.filter(|at| a.enabled && form::is_time(*at)) {
                row["until"] = next.into();
            }
            row
        };
        let rows: Vec<Value> = mine.enumerate().map(row).collect();
        let n = rows.len();
        let parts = match n {
            0 => Vec::new(),
            _ => vec![list(cut(rows, 200))],
        };
        Ok(content(Source::Automations, n.to_string(), parts))
    }

    fn details_content(&self, t: &Thread, side: &Side) -> Result<Value, ProtoError> {
        let agent = provider_name(t.provider);
        let model = t.model.clone();
        let model = model.or_else(|| self.default_model(t.provider).map(|m| m.name.clone()));
        let mut rows = vec![fact("Agent", agent)];
        rows.extend(model.map(|m| fact("Model", &m)));
        rows.push(fact("Mode", mode_label(t.permission_mode)));
        if let Some(only) = &t.tools {
            let only = match only.is_empty() {
                true => "only those that read".to_owned(),
                false => format!("those that read, and {}", only.join(", ")),
            };
            rows.push(fact("Tools", &only));
        }
        let project = self.projects()?.into_iter().find(|p| p.id == t.project_id);
        let worktree = matches!(t.workspace, Workspace::Worktree { .. });
        let place = match &project {
            _ if matches!(t.workspace, Workspace::Folder { .. }) => "A folder of its own".into(),
            Some(p) if !p.path.is_empty() => short_path(&p.path),
            _ => "No project".to_owned(),
        };
        rows.push(fact("Folder", &place));
        let git = side.git.as_ref();
        let branch = t
            .branch
            .clone()
            .or_else(|| git.and_then(|g| g.branch.clone()));
        if let Some(branch) = &branch {
            let mut line = vec![branch.clone()];
            line.extend(git.and_then(|g| match (g.ahead, g.behind) {
                (0, 0) => None,
                (a, 0) => Some(format!("{a} ahead")),
                (0, b) => Some(format!("{b} behind")),
                (a, b) => Some(format!("{a} ahead \u{b7} {b} behind")),
            }));
            line.extend(worktree.then(|| "worktree".to_owned()));
            rows.push(fact("Branch", &line.join(" \u{b7} ")));
        }
        // A clean tree is the normal state: say nothing.
        if let Some(n) = git.map(|g| g.dirty_files.len()).filter(|n| *n > 0) {
            rows.push(fact("Not committed", &many(n, "file")));
        }
        let mut parts = vec![json!({"part": "facts", "rows": rows})];
        parts.extend(mode_note(t.provider, t.permission_mode).map(text));

        let main = project.as_ref().filter(|p| p.default_thread_id == t.id);
        let default = AgentAccess::default_for(main.is_some());
        let now = t.agent_access.unwrap_or(default);
        let options: Vec<Value> = (ACCESS.iter())
            .map(|(access, value, label)| {
                let mut o = json!({"value": value, "label": label});
                if *access == default {
                    o["note"] = "default".into();
                }
                o
            })
            .collect();
        let value = ACCESS.iter().find(|a| a.0 == now).map_or("off", |a| a.1);
        parts.push(
            json!({"part": "choice", "id": "access", "label": "Threads its agent can use",
            "value": value, "options": options,
            "do": {"action": "command", "name": "agent-access"}}),
        );
        // A main thread and the orchestrator get their sub-threads' replies whatever is stored.
        let always =
            main.is_some_and(|p| p.single_thread) || (t.projectless() && t.parent_id.is_none());
        let mut auto = json!({"part": "switch", "id": "continue",
            "label": "Continue when a sub-thread finishes", "value": always || t.auto_continue,
            "do": {"action": "command", "name": "auto-continue"}});
        if always {
            auto["disabled"] = "This thread always does".into();
        }
        parts.push(auto);
        let fact = match branch {
            Some(b) => format!("{agent} \u{b7} {b}"),
            None => agent.to_owned(),
        };
        Ok(content(Source::Details, fact, parts))
    }

    /// What a button of these stands for.
    pub(crate) fn side_command(
        &self,
        thread: &ThreadId,
        act: &Value,
        entered: &BTreeMap<String, Value>,
        press: &str,
    ) -> Result<Doing, ProtoError> {
        let with = &act["with"];
        let text = |key: &str| with[key].as_str().unwrap_or_default().to_owned();
        let thread_id = thread.clone();
        let mut ask = None;
        let req = match act["name"].as_str().unwrap_or_default() {
            "compact" => Request::SendPrompt {
                thread_id,
                text: COMPACT.to_owned(),
            },
            "clear" => Request::ClearContext { thread_id },
            "refresh-tools" => Request::RestartAgent { thread_id },
            "refresh-limits" => Request::PlanLimits {
                provider: self.ctx(thread)?.thread.provider,
                again: true,
                start: true,
            },
            "bring-back" => Request::RestoreStash {
                thread_id,
                id: text("id"),
            },
            "stash-branch" => Request::StashToBranch {
                thread_id,
                id: text("id"),
            },
            "drop-stash" => {
                ask = Some(text("says"));
                Request::DropStash {
                    thread_id: ThreadId(text("thread")),
                    id: text("id"),
                }
            }
            "agent-access" => {
                let picked = entered.get("access").and_then(Value::as_str);
                let access = ACCESS.iter().find(|a| Some(a.1) == picked);
                let access = access.ok_or_else(|| bad("pick what it can use"))?.0;
                Request::SetAgentAccess {
                    thread_id,
                    access: Some(access),
                }
            }
            "auto-continue" => Request::SetAutoContinue {
                thread_id,
                on: entered.get("continue") == Some(&json!(true)),
            },
            _ => return Err(bad("this Bunshn cannot do that")),
        };
        Ok(Doing::new(thread, req, ask, press))
    }

    // --- What changes them ---

    fn side(&mut self, thread: &ThreadId) -> &mut Side {
        if self.sides.of.len() >= KEPT && !self.sides.of.contains_key(thread) {
            let watched = self.looked_at();
            self.sides.of.retain(|id, _| watched.contains(id));
        }
        self.sides.of.entry(thread.clone()).or_default()
    }

    /// Apps look at `threads` now, which none did before.
    pub(crate) fn sides_watched(&mut self, threads: &[ThreadId]) {
        for id in threads {
            let side = self.side(id);
            // What was known can be old by now.
            side.git_asked = false;
            side.tools_due.get_or_insert(false);
        }
        self.sides.news.notify_one();
    }

    /// The notes of `thread`, or of all, can be others now.
    pub(crate) fn side_noted(&mut self, thread: Option<&ThreadId>) {
        for (id, side) in &mut self.sides.of {
            if thread.is_none_or(|t| t == id) {
                side.notes.take();
            }
        }
    }

    /// The chats on show that one of `threads` works below.
    pub(crate) fn sides_above(&self, threads: &[ThreadId]) -> HashSet<ThreadId> {
        let (mut seen, mut next) = (HashSet::new(), threads.to_vec());
        while let Some(id) = next.pop() {
            let up = self.ctx(&id).ok().and_then(|c| c.thread.parent_id);
            next.extend(up.filter(|up| seen.insert(up.clone())));
        }
        seen
    }

    /// A turn has its snapshot: what it changed can be looked up.
    pub(crate) fn side_checked(&self) {
        self.sides.news.notify_one();
    }

    /// Git said how the checkout of `thread` stands.
    pub(crate) fn side_git(&mut self, thread: &ThreadId, status: &GitStatus) {
        if self.looked_at().contains(thread) {
            self.side(thread).git = Some(status.clone());
        }
    }

    /// A turn of `thread` ended.
    pub(crate) fn side_turn(&mut self, thread: &ThreadId, error: Option<&str>) {
        match error {
            Some(why) => {
                // Enough for a row.
                let why = why.chars().take(2000).collect();
                self.sides.errors.insert(thread.clone(), why);
            }
            None => drop(self.sides.errors.remove(thread)),
        }
        self.side_noted(Some(thread));
        // The agent runs now, and can tell them.
        if let Some(side) = self.sides.of.get_mut(thread) {
            side.tools_due.get_or_insert(false);
        }
        self.sides.news.notify_one();
    }

    pub(crate) fn side_gone(&mut self, thread: &ThreadId) {
        self.sides.of.remove(thread);
        self.sides.errors.remove(thread);
        self.sides.runs.remove(thread);
    }

    /// Whether a helper of an agent began or ended with this call.
    pub(crate) fn side_call(&mut self, call: &str, began: Option<&str>) -> bool {
        match began {
            Some(tool) if workers::is_helper(tool) => self.sides.helpers.insert(call.to_owned()),
            Some(_) => false,
            None => self.sides.helpers.remove(call),
        }
    }

    /// The commands of `thread`: one is new, ended or is no longer there. What it writes is not in
    /// a widget.
    pub(crate) fn side_run(&mut self, event: &EphemeralEvent) {
        let thread = match event {
            EphemeralEvent::RunChanged { thread_id, run } => {
                let runs = self.sides.runs.entry(thread_id.clone()).or_default();
                let was = runs.iter().position(|r| r.id == run.id);
                if was.is_some_and(|i| runs[i].ended_at == run.ended_at) {
                    return;
                }
                match was {
                    Some(i) => runs[i] = run.clone(),
                    None => runs.push(run.clone()),
                }
                thread_id
            }
            EphemeralEvent::RunRemoved { thread_id, id } => {
                if let Some(runs) = self.sides.runs.get_mut(thread_id) {
                    runs.retain(|r| r.id != *id);
                }
                thread_id
            }
            _ => return,
        };
        self.follow_one(thread, Source::Threads);
    }

    /// What is used of a plan was read.
    pub(crate) fn sides_limits(&mut self, p: Provider) {
        for id in self.looked_at() {
            if self.ctx(&id).is_ok_and(|c| c.thread.provider == p) {
                self.follow_one(&id, Source::Usage);
            }
        }
        self.sides.news.notify_one();
    }

    pub(crate) fn side_default(&mut self, p: Provider, model: Option<ModelInfo>) {
        let was = self.default_model(p).map(|m| m.id.clone());
        if was == model.as_ref().map(|m| m.id.clone()) {
            return;
        }
        self.sides.defaults.retain(|d| d.0 != p);
        self.sides.defaults.extend(model.map(|m| (p, m)));
        self.sides_limits(p);
        for id in self.looked_at() {
            self.follow_one(&id, Source::Details);
        }
    }

    /// The agent of `req` was stopped by the user: its tool servers start again.
    pub(crate) fn sides_after(&mut self, req: &Request) {
        match req {
            Request::RestartAgent { thread_id } if self.looked_at().contains(thread_id) => {
                let side = self.side(thread_id);
                (side.tools_due, side.starting) = (Some(true), true);
                side.tools_error = None;
                self.follow_one(thread_id, Source::Tools);
            }
            Request::ClearContext { thread_id } if self.looked_at().contains(thread_id) => {
                self.side(thread_id).tools_due.get_or_insert(false);
            }
            _ => return,
        }
        self.sides.news.notify_one();
    }

    fn side_tools(&mut self, thread: &ThreadId, start: bool, got: Result<Response, ProtoError>) {
        let side = self.side(thread);
        if start {
            side.starting = false;
        }
        match got {
            Ok(Response::ToolServers(list)) => side.tools = list,
            // Only what the user asked for says that it failed.
            Err(e) if start => side.tools_error = Some(e.message),
            _ => {}
        }
        self.follow_one(thread, Source::Tools);
    }

    fn side_changes(&mut self, thread: &ThreadId, turn: TurnId, files: Vec<Changed>) {
        let side = self.side(thread);
        if side.changes.as_ref().is_some_and(|c| c.0 == turn) {
            side.changes = Some((turn, files));
            self.follow_one(thread, Source::Changes);
        }
    }

    /// What to look up now, which counts as under way from here on, and when a number gets old.
    fn sides_due(&mut self) -> (Vec<Job>, Option<Duration>) {
        let (mut go, mut next) = (Vec::new(), None::<i64>);
        for id in self.looked_at() {
            let Ok(t) = self.ctx(&id).map(|c| c.thread) else {
                continue;
            };
            let turn = self.changed_turn(&id).ok().flatten().map(|t| t.turn_id);
            let side = self.side(&id);
            if !std::mem::replace(&mut side.git_asked, true) {
                go.push(Job::Git(id.clone()));
            }
            if let Some(start) = side.tools_due.take() {
                go.push(Job::Tools(id.clone(), start));
            }
            if let Some(turn) = turn
                && side.changes.as_ref().is_none_or(|c| c.0 != turn)
            {
                side.changes = Some((turn.clone(), Vec::new()));
                go.push(Job::Changes(id.clone(), turn));
            }
            let now = now_ms();
            if let Some(r) = self.reading(t.provider)
                && let Some(age) = r.age(now).filter(|a| *a < OLD)
            {
                // A limit that is reset says nothing any more either.
                let resets = r.windows(now).iter().filter_map(|w| w.resets_at);
                let resets = resets.map(|at| r.local(at) - now).filter(|left| *left > 0);
                next = resets.chain([OLD - age]).chain(next).min();
            }
        }
        (go, next.map(|ms| Duration::from_millis(ms as u64 + 1000)))
    }
}

impl Core {
    /// Look up what the widgets of the threads on show say that the store does not know. Nothing
    /// runs while no app looks.
    pub(crate) async fn follow_sides(self: Arc<Self>) {
        let news = lock(&self.store).sides.news.clone();
        loop {
            let (go, old) = lock(&self.store).sides_due();
            for job in go {
                let core = self.clone();
                tokio::spawn(async move { core.side_job(job).await });
            }
            match old {
                None => news.notified().await,
                Some(left) => {
                    let until = Instant::now() + left;
                    tokio::select! {
                        _ = tokio::time::sleep_until(until.into()) => {
                            // An old number is never shown.
                            let mut store = lock(&self.store);
                            for id in store.looked_at() {
                                store.follow_one(&id, Source::Usage);
                            }
                        }
                        _ = news.notified() => {}
                    }
                }
            }
        }
    }

    async fn side_job(&self, job: Job) {
        match job {
            Job::Git(id) => {
                let store = self.store.clone();
                let look = move || crate::workspace::refresh_quiet(&store, &id);
                let _ = tokio::task::spawn_blocking(look).await;
            }
            Job::Tools(id, start) => {
                let got = self.tool_servers(&id, start).await;
                lock(&self.store).side_tools(&id, start, got);
            }
            Job::Changes(id, turn) => {
                let (thread, scope) = (id.clone(), DiffScope::Turn(turn.clone()));
                let got = self
                    .blocking(move |s, cp| checkpoint::get_diff(s, cp, &thread, &scope))
                    .await;
                let mut store = lock(&self.store);
                if let Ok(Response::Diff(files)) = got {
                    let files = files
                        .into_iter()
                        .map(|f| (f.path, f.additions, f.deletions));
                    store.side_changes(&id, turn, files.collect());
                } else if let Some(side) = store.sides.of.get_mut(&id) {
                    // The next news asks again.
                    side.changes.take_if(|c| c.0 == turn);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::{Pressing, Step, Watch};
    use bunshn_client::widgets::{Kind, View};
    use bunshn_protocol::{
        AccountLimits, Automation, Event, LimitState, LimitWindow, ProjectId, Role, Trigger, Usage,
    };

    struct Rig {
        s: Store,
        thread: ThreadId,
        project: ProjectId,
        watch: Arc<Watch>,
    }

    impl Rig {
        fn new() -> Self {
            let dir = crate::temp::temp_dir("side-widgets");
            let mut s = Store::open(&dir.join("t.db")).unwrap();
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let watch = s.watch_widgets();
            Rig {
                s,
                thread: p.default_thread_id,
                project: p.id,
                watch,
            }
        }

        fn look(&mut self) -> Vec<(String, View)> {
            let scope = form::of_thread(&self.thread);
            let watch = self.watch.clone();
            let got = self.s.get_widgets(&watch, vec![scope], vec![]).unwrap();
            let Response::Widgets(w) = got else {
                panic!("widgets")
            };
            let mut all: Vec<_> = (w.list.into_iter())
                .map(|w| (form::about(&w.about).order, w.id, form::read(&w.content)))
                .filter(|w| !w.2.lines.is_empty())
                .collect();
            all.sort_by_key(|w| w.0);
            all.into_iter().map(|w| (w.1, w.2)).collect()
        }

        fn view(&mut self, title: &str) -> Option<View> {
            let found = self.look().into_iter().find(|w| w.1.title == title);
            found.map(|w| w.1)
        }

        /// What the widget says, and what each thing that can be pressed is called.
        fn said(&mut self, title: &str) -> Vec<String> {
            let view = self.view(title).unwrap_or_default();
            let line = |l: &form::Line| {
                let off = l.press.as_ref().map_or("", |p| &p.disabled);
                let words = [&*l.title, &l.note, off].into_iter();
                let words: Vec<_> = words.filter(|w| !w.is_empty()).collect();
                words.join(" | ")
            };
            view.lines.iter().map(line).collect()
        }

        fn press(&mut self, title: &str, part: &str, values: Value) -> Result<Doing, String> {
            let (id, view) = (self.look().into_iter().find(|w| w.1.title == title)).unwrap();
            let press = (view.lines.iter()).filter_map(|l| l.press.clone());
            let press = press.into_iter().find(|p| p.part == part).unwrap();
            let press = Pressing {
                id,
                part: part.into(),
                act: press.act,
                values: values.to_string(),
                confirm: None,
                thread: None,
            };
            let watch = self.watch.clone();
            match self.s.press_widget(&watch, press) {
                Ok(Step::Do(doing)) => Ok(*doing),
                Ok(Step::Say(said)) => panic!("{said:?}"),
                Err(e) => Err(e.message),
            }
        }

        fn turn(&mut self, thread: &ThreadId, n: i64, usage: Option<Usage>, error: Option<&str>) {
            let id = TurnId(format!("{}-{n}", thread.0));
            let usage_bytes = usage.as_ref().map(|u| json!(u).to_string());
            self.s
                .db
                .execute(
                    "INSERT INTO turns(turn_id, thread_id, started_at, finished_at, ok, usage)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    params![
                        id.0,
                        thread.0,
                        now_ms() - 600_000,
                        now_ms() - 300_000,
                        error.is_none(),
                        usage_bytes
                    ],
                )
                .unwrap();
            let done = Event::TurnCompleted {
                thread_id: thread.clone(),
                turn_id: id,
                ok: error.is_none(),
                error: error.map(str::to_owned),
                usage,
            };
            self.s.emit(thread, None, vec![done]).unwrap();
        }

        fn child(&mut self, title: &str) -> ThreadId {
            let t = self
                .s
                .new_top_thread(&self.project, title.into())
                .unwrap()
                .id;
            self.s
                .db
                .execute(
                    "UPDATE threads SET parent_id = ?2, origin = 2 WHERE id = ?1",
                    params![t.0, self.thread.0],
                )
                .unwrap();
            t
        }
    }

    fn used(cost: f64, used: u64) -> Usage {
        Usage {
            input_tokens: 12_000,
            output_tokens: 1_000,
            cost_usd: cost,
            context_used: Some(used),
            context_window: Some(200_000),
        }
    }

    #[test]
    fn a_new_chat_says_only_what_there_is() {
        let mut r = Rig::new();
        let titles: Vec<String> = r.look().into_iter().map(|w| w.1.title).collect();
        assert_eq!(titles, ["Usage", "Tools", "Details"]);
    }

    /// Nobody looks: nothing is written for the chat, and an app that comes sees how it is.
    #[test]
    fn they_are_written_only_for_a_chat_that_is_open() {
        let mut r = Rig::new();
        let (own, other) = (r.thread.clone(), r.child("Other"));
        let n = |r: &Rig| -> i64 {
            let sql = "SELECT COUNT(*) FROM widgets";
            r.s.db.query_row(sql, [], |r| r.get(0)).unwrap()
        };
        r.turn(&own, 1, Some(used(0.1, 53_000)), None);
        r.turn(&other, 1, None, None);
        assert_eq!(n(&r), 0);
        assert_eq!(r.view("Context").unwrap().fact, "53k of 200k");
        let all = n(&r);
        r.turn(&other, 2, Some(used(0.1, 1)), None);
        assert_eq!(n(&r), all);
        // And for one that is, at once.
        while r.watch.take().is_some() {}
        std::thread::sleep(Duration::from_millis(600));
        r.turn(&own, 2, Some(used(0.1, 106_000)), None);
        assert!(r.watch.take().is_some());
        assert_eq!(r.view("Context").unwrap().fact, "106k of 200k");
    }

    #[test]
    fn what_works_below_shows_with_its_state() {
        let mut r = Rig::new();
        let (a, b) = (r.child("Write the tests"), r.child("Fix the docs"));
        r.turn(&a, 1, None, None);
        r.turn(&b, 1, None, Some("no network"));
        let run = |id, ended_at| EphemeralEvent::RunChanged {
            thread_id: r.thread.clone(),
            run: Run {
                id,
                command: "npm run dev".into(),
                started_at: now_ms() - 120_000,
                ended_at,
                code: None,
                last_line: String::new(),
                action: None,
                setup: false,
            },
        };
        let (on, over) = (run(1, None), run(1, Some(now_ms())));
        r.s.side_run(&on);
        let v = r.view("Threads").unwrap();
        assert_eq!(v.fact, "1 at work");
        let has = |v: &View, title: &str, note: &str, state| {
            let found = v.lines.iter().find(|l| l.title == title).unwrap();
            assert_eq!((&*found.note, found.state), (note, state), "{title}");
            assert!(found.press.is_some());
        };
        has(&v, "npm run dev", "command", form::State::Working);
        has(&v, "Write the tests", "new", form::State::Done);
        has(
            &v,
            "Fix the docs",
            "new \u{b7} Turn failed: no network",
            form::State::Failed,
        );
        r.s.side_run(&over);
        let v = r.view("Threads").unwrap();
        has(&v, "npm run dev", "command", form::State::Skipped);
        // A chat with many keeps the older ones out of sight.
        for n in 0..8 {
            let t = r.child(&format!("Done {n}"));
            r.turn(&t, 1, None, None);
        }
        let said = r.said("Threads");
        assert!(said.contains(&"6 more finished".to_owned()), "{said:?}");
    }

    #[test]
    fn the_context_can_be_compacted_and_cleared_while_the_agent_is_idle() {
        let mut r = Rig::new();
        let id = r.thread.clone();
        r.turn(&id, 1, Some(used(0.1, 180_000)), None);
        let v = r.view("Context").unwrap();
        let bar = &v.lines[0];
        assert_eq!(
            (bar.kind, bar.share, bar.state),
            (Kind::Progress, 0.9, form::State::Failed)
        );
        let does = r.press("Context", "compact", json!({})).unwrap();
        assert!(matches!(does.req, Request::SendPrompt { text, .. } if text == COMPACT));
        let does = r.press("Context", "clear", json!({})).unwrap();
        assert!(matches!(does.req, Request::ClearContext { thread_id } if thread_id == id));
        let note = Event::MessageAppended {
            thread_id: id.clone(),
            role: Role::System,
            text: CONTEXT_CLEARED.into(),
            message_id: None,
        };
        r.s.emit(&id, None, vec![note]).unwrap();
        assert_eq!(r.view("Context").unwrap().fact, "");
        let why = r.press("Context", "clear", json!({})).err().unwrap();
        assert_eq!(why, "The agent starts afresh already");
        r.s.emit(&id, Some(ThreadStatus::Working), vec![]).unwrap();
        let said = r.said("Context");
        assert!(
            said.iter().any(|l| l.ends_with("The agent is at work")),
            "{said:?}"
        );
    }

    #[test]
    fn the_cost_and_the_plan_are_in_one() {
        let mut r = Rig::new();
        let id = r.thread.clone();
        r.turn(&id, 1, Some(used(0.2, 1)), None);
        r.turn(&id, 2, Some(used(1., 1)), Some("it broke"));
        let said = r.said("Usage");
        assert!(
            said.contains(&"Cost | $1.20 in 2 turns".to_owned()),
            "{said:?}"
        );
        assert!(said.contains(&"Not read yet.".to_owned()), "{said:?}");
        let does = r.press("Usage", "limits", json!({})).unwrap();
        assert!(matches!(
            does.req,
            Request::PlanLimits {
                again: true,
                start: true,
                ..
            }
        ));
        let now = now_ms();
        let window = |long: &str, used, models: Vec<String>| LimitWindow {
            short: "5h".into(),
            long: long.into(),
            used,
            full: false,
            resets_at: Some(now + 3_600_000),
            minutes: Some(300),
            models,
            full_at: Some(now + 1_800_000),
        };
        r.s.limits_were_read(&AccountLimits {
            provider: Provider::ClaudeCode,
            plan: Some("max".into()),
            state: LimitState::Known(vec![
                window("5-hour", 340, vec![]),
                window("7 days, Fable", 990, vec!["fable".into()]),
            ]),
            read_at: now,
            now,
            account: None,
        });
        let v = r.view("Usage").unwrap();
        assert_eq!(v.fact, "$1.20 \u{b7} 5h 34%");
        let bars: Vec<_> = v
            .lines
            .iter()
            .filter(|l| l.kind == Kind::Progress)
            .collect();
        assert_eq!((&*bars[0].title, &*bars[0].note), ("5-hour", "34%"));
        assert_eq!(bars[0].mark, Some(0.8));
        let columns = v.lines.iter().find(|l| l.kind == Kind::Columns).unwrap();
        assert_eq!(columns.bars[1].state, form::State::Failed);
        assert_eq!(columns.bars[0].share, 0.2);
        let said = r.said("Usage");
        for line in ["Max plan | checked", "5-hour is full at this pace"] {
            assert!(said.contains(&line.to_owned()), "{said:?}");
        }
    }

    #[test]
    fn a_limit_that_is_reset_is_drawn_again_at_once() {
        let mut r = Rig::new();
        r.look();
        let now = now_ms();
        let window = LimitWindow {
            resets_at: Some(now + 60_000),
            minutes: Some(300),
            used: 950,
            short: "5h".into(),
            long: "5-hour".into(),
            full: false,
            models: vec![],
            full_at: None,
        };
        r.s.limits_read
            .retain(|l| l.provider != Provider::ClaudeCode);
        r.s.limits_read.push(AccountLimits {
            provider: Provider::ClaudeCode,
            read_at: now,
            now,
            state: LimitState::Known(vec![window]),
            plan: None,
            account: None,
        });
        let left = r.s.sides_due().1.unwrap();
        assert!(left <= Duration::from_secs(61), "{left:?}");
    }

    #[test]
    fn tools_say_what_did_not_start() {
        let mut r = Rig::new();
        let id = r.thread.clone();
        r.look();
        let server = |name: &str, state, error: Option<&str>| ToolServer {
            name: name.into(),
            state,
            tools: (state == ToolServerState::Ready).then_some(3),
            error: error.map(str::to_owned),
        };
        let list = vec![
            server("docs", ToolServerState::Ready, None),
            server("mail", ToolServerState::Failed, Some("no such file")),
        ];
        let does = r.press("Tools", "refresh", json!({})).unwrap();
        assert!(matches!(does.req, Request::RestartAgent { .. }));
        r.s.sides_after(&does.req);
        assert_eq!(r.view("Tools").unwrap().fact, "starting");
        assert!(r.press("Tools", "refresh", json!({})).is_err());
        r.s.side_tools(&id, true, Ok(Response::ToolServers(list)));
        assert_eq!(r.view("Tools").unwrap().fact, "1 of 2 did not start");
        let said = r.said("Tools");
        assert_eq!(
            said[..3],
            [
                "docs | 3 tools",
                "mail | did not start",
                "mail: no such file"
            ]
        );
        // After a turn they are asked again: one can have come up, or gone.
        r.s.sides_due();
        r.turn(&id, 1, None, None);
        let (jobs, _) = r.s.sides_due();
        assert!(jobs.iter().any(|j| matches!(j, Job::Tools(_, false))));
    }

    #[test]
    fn what_the_agent_can_use_is_the_users_to_set() {
        let mut r = Rig::new();
        let does = r
            .press("Details", "access", json!({"access": "off"}))
            .unwrap();
        let access = Some(AgentAccess::Off);
        assert!(matches!(&does.req, Request::SetAgentAccess { access: a, .. } if *a == access));
        r.s.handle(does.req).unwrap();
        let v = r.view("Details").unwrap();
        let choice = v.lines.iter().find(|l| l.kind == Kind::Choice).unwrap();
        assert_eq!(choice.value, "off");
        let does = r
            .press("Details", "continue", json!({"continue": true}))
            .unwrap();
        assert!(matches!(
            does.req,
            Request::SetAutoContinue { on: true, .. }
        ));
        assert!(
            r.press("Details", "access", json!({"access": "root"}))
                .is_err()
        );

        // An agent can have the same card, to read.
        let own = r.thread.clone();
        for source in [
            Source::Details,
            Source::Tools,
            Source::Context,
            Source::Stashed,
        ] {
            let mut made = r.s.side_content(source, &own).unwrap();
            crate::pull_widget::to_read(&mut made);
            form::check(&made, false).unwrap();
            assert!(!made.to_string().contains("command"), "{made}");
        }
    }

    #[test]
    fn stashes_of_the_checkout_can_be_seen_and_brought_back() {
        let r = Rig::new();
        let t = r.s.ctx(&r.thread).unwrap().thread;
        let stash = |id: &str, branch: &str, worktree: Option<&str>| Stash {
            id: id.into(),
            project_id: t.project_id.clone(),
            thread_id: ThreadId("other".into()),
            branch: branch.into(),
            worktree: worktree.map(str::to_owned),
            created_at: now_ms(),
            files: 2,
            conflicts: Vec::new(),
        };
        let t = Thread {
            branch: Some("main".into()),
            ..t.clone()
        };
        let all = [
            stash("a", "main", None),
            stash("b", "old", None),
            stash("c", "main", Some("/w")),
        ];
        let made = form::check(&stashed(&all, &t), true).unwrap();
        let acts = form::acts(&made, &Default::default(), || Ok::<_, ()>(1)).unwrap();
        let v = form::read(&form::filled(&made, &acts).to_string());
        assert_eq!(v.fact, "4 files");
        let parts: Vec<_> = (v.lines.iter())
            .map(|l| (l.title.as_str(), l.press.as_ref().unwrap()))
            .map(|(t, p)| format!("{t} {} {}", p.part, !p.warning.is_empty()))
            .collect();
        assert_eq!(
            parts,
            [
                "2 files show-b false",
                "Bring back here back-b true",
                "Keep as a branch keep-b false",
                "Delete drop-b false",
                "2 files show-a false",
                "Bring back back-a false",
                "Keep as a branch keep-a false",
                "Delete drop-a false",
            ]
        );
        let drop = form::pressed(&made)
            .into_iter()
            .find(|p| p.0 == "drop-a")
            .unwrap()
            .1;
        let does =
            r.s.side_command(&r.thread, &drop["do"], &BTreeMap::new(), "")
                .unwrap();
        assert!(
            does.ask
                .unwrap()
                .starts_with("Delete 2 files stashed on main?")
        );
        assert!(matches!(does.req, Request::DropStash { thread_id, .. } if thread_id.0 == "other"));
    }

    #[test]
    fn automations_that_work_in_the_chat_are_listed() {
        let mut r = Rig::new();
        r.look();
        let other = r.child("Other");
        let here = AutomationTarget::Thread(r.thread.clone());
        for (name, target) in [
            ("update the docs", here),
            ("look at it", AutomationTarget::NewChild(r.thread.clone())),
            ("elsewhere", AutomationTarget::Thread(other)),
            ("new", AutomationTarget::NewThread),
        ] {
            let a = Automation {
                id: String::new(),
                project_id: r.project.clone(),
                name: name.into(),
                prompt: "x".into(),
                trigger: Trigger::TurnEnded {
                    source: r.thread.clone(),
                    children: false,
                    ok: Some(true),
                },
                target,
                enabled: true,
                created_by: None,
                last_run: None,
                next_run: None,
                last_error: None,
            };
            r.s.put_automation(a).unwrap();
        }
        assert_eq!(
            r.said("Automations"),
            [
                "When it finishes a turn: update the docs",
                "When it finishes a turn: look at it"
            ]
        );
    }

    #[test]
    fn everything_fits_however_much_there_is() {
        let mut r = Rig::new();
        r.look();
        for n in 0..300 {
            let run = Run {
                id: n,
                command: format!("echo {}", "x".repeat(290)),
                started_at: now_ms(),
                ended_at: (n % 2 == 0).then(now_ms),
                code: Some(1),
                last_line: "y".repeat(160),
                action: None,
                setup: false,
            };
            let thread_id = r.thread.clone();
            r.s.sides.runs.entry(thread_id).or_default().push(run);
        }
        r.s.follow_one(&r.thread.clone(), Source::Threads);
        let v = r.view("Threads").unwrap();
        assert!(v.lines.len() > 100, "{}", v.lines.len());
        assert_eq!(v.fact, "150 at work");
    }

    #[test]
    fn a_path_has_no_name_of_the_user() {
        let home = std::env::var("USERPROFILE")
            .or_else(|_| std::env::var("HOME"))
            .unwrap();
        assert_eq!(short_path(&format!("{home}/code")), "~/code");
        assert_eq!(
            short_path(&format!("{home}er/code")),
            format!("{home}er/code")
        );
    }
}
