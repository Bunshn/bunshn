//! The widget of a thread's pull request: what it shows, when its host is asked, and what its
//! buttons do. Each button stands for a request that every client can send, and passes the same
//! table of rights (`rights.rs`) before anything is asked or done.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use bunshn_client::{
    pulls::{self, Offer},
    widgets as form,
    words::fmt_secs,
};
use bunshn_protocol::{
    CheckRun, CheckState, MergeHow, MergeMethod, MergeOf, PrInfo, PrState, ProtoError,
    PullRequestDetails, Replaces, Request, Response, SyncOutcome, Thread, ThreadId, UpdateMethod,
    WidgetPressed, Workspace,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Notify;

use crate::{
    Core,
    store::{Store, bad, internal, lock},
    widgets::{Next, Pressing, Step, Watch},
};

/// How often checks that run are looked at, while an app looks at their thread.
const LOOK: Duration = Duration::from_secs(30);
/// The same when none runs: a review or a merge elsewhere shows at the next look.
const SLOW_LOOK: Duration = Duration::from_secs(300);
/// An app that comes to a thread does not ask again for what was seen so short a time ago.
const FRESH: Duration = Duration::from_secs(10);
/// Hosts are asked about so many threads at once.
const AT_ONCE: usize = 4;
/// Threads whose pull request is kept in memory.
const KEPT: usize = 64;
/// Passed checks are folded from more than this on.
const FOLD: usize = 5;
/// The most rows of one kind: the first that fits, as names and addresses can be long.
pub(crate) const ROWS: [usize; 3] = [50, 10, 0];
/// How the user merged last.
const HOW: &str = "pull_how";

/// What is known of the pull requests.
#[derive(Default)]
pub(crate) struct Pulls {
    of: HashMap<ThreadId, Seen>,
    /// The number of the last look.
    looks: u64,
    /// The buttons at work, by thread and [`Doing::what`].
    busy: HashSet<(ThreadId, String)>,
    /// There may be one to look at.
    news: Arc<Notify>,
}

#[derive(Default)]
struct Seen {
    details: Option<PullRequestDetails>,
    /// Commits that are not pushed.
    ahead: u32,
    /// The look that `details` is from: an earlier one that ends later is old.
    look: u64,
    looked: Option<Instant>,
    /// What the thread said of it at the last look.
    tried: Option<PrInfo>,
    due: Option<Instant>,
    asking: bool,
    /// A push or a merge starts something a moment later: look once more soon.
    again: bool,
}

/// How to merge, as last done.
#[derive(Default, Clone, Copy, Serialize, Deserialize)]
struct How {
    method: Option<MergeMethod>,
    keep_branch: bool,
    keep_worktree: bool,
}

/// What a button is about to do that a client can also ask for by itself.
pub(crate) struct Doing {
    pub thread: ThreadId,
    pub req: Request,
    /// What the user has yet to say yes to.
    pub ask: Option<String>,
    /// For `Watch::ask`: the press and all that it would do.
    pub what: String,
    keep: Option<How>,
    /// Where a command runs, as the question has it: not where the thread has moved since.
    pub folder: Option<String>,
}

impl Doing {
    pub fn new(thread: &ThreadId, req: Request, ask: Option<String>, press: &str) -> Self {
        // All that it would do is in the request.
        let what = json!([press, format!("{req:?}"), ask]).to_string();
        Doing {
            thread: thread.clone(),
            req,
            ask,
            what,
            keep: None,
            folder: None,
        }
    }
}

/// Whether [`Store::pulls_after`] has something to do after it.
pub(crate) fn concerns(req: &Request) -> bool {
    matches!(
        req,
        Request::Push { .. }
            | Request::ForcePush { .. }
            | Request::MergePullRequest { .. }
            | Request::SetAutoMerge { .. }
            | Request::MarkPullRequestReady { .. }
            | Request::ForgeSetToken { .. }
            | Request::ForgeSignInPoll { .. }
            | Request::ForgeSignOut { .. }
    )
}

fn runs(d: &PullRequestDetails) -> bool {
    d.counts().is_some_and(|c| c.running > 0)
}

/// Whether `d` is what the thread says of its pull request.
fn same(d: &PullRequestDetails, pr: &PrInfo) -> bool {
    (&d.url, d.state, d.counts()) == (&pr.url, pr.state, pr.checks)
}

// --- What it shows ---

struct Shown<'a> {
    pr: &'a PrInfo,
    /// As the thread has it, for when the host was not asked yet.
    title: String,
    d: Option<&'a PullRequestDetails>,
    ahead: u32,
    push: Option<&'a Replaces>,
    branch: &'a str,
    worktree: bool,
    how: How,
    /// The host was told to merge it, and is still at it.
    merging: bool,
    /// The most rows of one kind.
    rows: usize,
}

/// Whether `url` can stand in a widget.
fn is_page(url: &str) -> bool {
    form::is_web(url) && form::fit(url, 2000).as_deref() == Some(url)
}

fn check_row(n: usize, c: &CheckRun) -> Value {
    let state = match c.state {
        CheckState::Failed => "failed",
        CheckState::Running => "working",
        CheckState::Passed => "done",
        CheckState::Skipped => "skipped",
    };
    let name = form::fit(&c.name, 200).unwrap_or_else(|| "\u{2026}".into());
    let mut row = json!({"title": name, "state": state});
    match (c.state, c.started_at, c.finished_at) {
        (CheckState::Running, Some(since), _) if form::is_time(since) => {
            row["since"] = since.into()
        }
        (_, Some(since), Some(until)) if until.saturating_sub(since) >= 1000 => {
            row["note"] = fmt_secs(until.saturating_sub(since) / 1000).into();
        }
        _ => {}
    }
    let page = c.url.as_ref().filter(|u| is_page(u));
    if c.state == CheckState::Failed {
        let does = match (&c.log, page) {
            (Some(log), None) => Some(("Log", json!({"action": "open", "log": log}))),
            (Some(log), Some(page)) => {
                let does = json!({"action": "open", "log": log, "page": page});
                Some(("Log", does))
            }
            (None, Some(page)) => Some(("Open", json!({"action": "open", "web": page}))),
            (None, None) => None,
        };
        if let Some((label, does)) = does {
            row["id"] = format!("check-{n}").into();
            row["label"] = label.into();
            row["do"] = does;
        }
    }
    row
}

fn check_rows(d: &PullRequestDetails, state: CheckState, most: usize) -> Vec<Value> {
    let all: Vec<_> = d.checks.iter().filter(|c| c.state == state).collect();
    let shown = all.iter().take(most).enumerate();
    let mut rows: Vec<_> = shown.map(|(n, c)| check_row(n, c)).collect();
    if all.len() > most {
        let left = all.len() - most;
        let title = match (most, state) {
            (0, CheckState::Failed) => format!("{left} failed"),
            (0, CheckState::Running) => format!("{left} running"),
            (0, _) => format!("{left} passed"),
            _ => format!("{left} more"),
        };
        rows.push(json!({"title": title}));
    }
    rows
}

pub(crate) fn button(id: &str, label: &str, name: &str, with: Value) -> Value {
    json!({
        "part": "button",
        "id": id,
        "label": form::fit(label, 40),
        "do": {"action": "command", "name": name, "with": with},
    })
}

fn shows(s: &Shown<'_>) -> Value {
    let open = s.pr.state == PrState::Open;
    let named = s.d.map(|d| &*d.title).filter(|t| !t.is_empty());
    let named = form::fit(named.unwrap_or(&s.title), 100);
    let mut title = named.unwrap_or_else(|| "Pull request".into());
    if let Some(n) = s.pr.number {
        title = format!("{title} #{n}");
    }
    let mut head = json!({"text": title});
    match s.pr.state {
        PrState::Open => {}
        PrState::Merged => head["state"] = "done".into(),
        PrState::Closed => head["state"] = "skipped".into(),
    }
    if is_page(&s.pr.url) {
        head["do"] = json!({"action": "open", "web": s.pr.url});
    }
    let base = s.d.and_then(|d| form::fit(&d.base, 200));
    let into = match (s.pr.state, base) {
        (PrState::Merged, Some(b)) => format!("Merged into {b}"),
        (PrState::Merged, None) => "Merged".into(),
        (PrState::Closed, _) => "Closed".into(),
        (PrState::Open, Some(b)) if s.d.is_some_and(|d| d.draft) => {
            format!("into {b} \u{b7} draft")
        }
        (PrState::Open, Some(b)) => format!("into {b}"),
        (PrState::Open, None) => "Open".into(),
    };
    let mut parts = vec![json!({"part": "text", "text": into})];
    if open {
        open_parts(s, &mut parts);
    }
    let mut out = json!({
        "title": head,
        "icon": "git-pull-request",
        "finished": !open,
        "parts": parts,
    });
    if let Some(fact) = pulls::says(s.pr) {
        out["fact"] = fact.into();
    }
    out
}

fn open_parts(s: &Shown<'_>, parts: &mut Vec<Value>) {
    let list = |rows: Vec<Value>| json!({"part": "list", "rows": rows});
    if let Some(d) = s.d {
        let of = |state| d.checks.iter().filter(|c| c.state == state).count();
        let mut rows = check_rows(d, CheckState::Failed, s.rows);
        rows.extend(check_rows(d, CheckState::Running, s.rows));
        let passed = of(CheckState::Passed);
        if passed <= FOLD {
            rows.extend(check_rows(d, CheckState::Passed, s.rows));
        }
        if !rows.is_empty() {
            parts.push(list(rows));
        }
        if passed > FOLD {
            parts.push(
                json!({"part": "group", "title": format!("{passed} passed"), "folded": true,
                "parts": [list(check_rows(d, CheckState::Passed, s.rows))]}),
            );
        }
        let skipped = of(CheckState::Skipped);
        if skipped > 0 {
            let row = json!({"title": format!("{skipped} skipped"), "state": "skipped"});
            parts.push(list(vec![row]));
        }
        if let Some(why) = d.missing.as_deref().and_then(|w| form::fit(w, 300)) {
            parts.push(json!({"part": "notice", "text": why}));
            parts.push(
                json!({"part": "button", "id": "settings", "label": "Git settings",
                "do": {"action": "open", "tool": "git-settings"}}),
            );
        }
    }
    let to_push = match s.push {
        Some(p) => Some((
            pulls::replaces(p, s.branch),
            "force-push",
            "Force-push",
            json!({"expect": p.expect, "says": pulls::replaces(p, s.branch)}),
        )),
        None if s.ahead > 0 => Some((
            format!("{} not pushed", pulls::commits(s.ahead)),
            "push",
            "Push",
            json!({}),
        )),
        None => None,
    };
    if let Some((says, name, label, with)) = to_push {
        parts.push(list(vec![
            json!({"id": "push", "title": form::fit(&says, 300),
            "label": label, "do": {"action": "command", "name": name, "with": with}}),
        ]));
    }
    let m = s.d.and_then(|d| d.merge.as_ref());
    if let Some(why) = m.and_then(|m| m.blocked.as_deref()) {
        parts.extend(form::fit(why, 300).map(|why| json!({"part": "notice", "text": why})));
    }
    if s.merging {
        parts.push(json!({"part": "notice", "text": "The host is still merging it"}));
    }
    let failed = s.pr.checks.map_or(0, |c| c.failed);
    if failed > 0 {
        let head = s.d.map(|d| &d.head);
        let label = pulls::fix_label(failed);
        parts.push(button("fix", label, "fix-checks", json!({"head": head})));
    }
    if let Some(d) = s.d {
        next_parts(s, d, parts);
    }
}

/// The one thing that comes next, with what can be picked for it.
fn next_parts(s: &Shown<'_>, d: &PullRequestDetails, parts: &mut Vec<Value>) {
    let Some(m) = &d.merge else {
        return;
    };
    let head = json!({"head": d.head, "base": d.base});
    let (label, name) = match pulls::offer(d, s.ahead) {
        Offer::Nothing => return,
        Offer::Update => {
            let label = format!("Update from {}", d.base);
            return parts.push(button("next", &label, "update", head));
        }
        Offer::Ready => return parts.push(button("next", "Mark as ready", "ready", head)),
        Offer::Waiting => {
            parts.push(
                json!({"part": "list", "rows": [{"id": "next", "title": "Merges when ready",
                "state": "current", "label": "Cancel",
                "do": {"action": "command", "name": "auto-off", "with": head}}]}),
            );
            return;
        }
        Offer::WhenReady => ("Merge when ready", "auto"),
        Offer::Merge => ("Merge", "merge"),
    };
    let picked = s.how.method.filter(|p| m.methods.contains(p));
    let Some(first) = picked.or(m.methods.first().copied()) else {
        return;
    };
    let option = |way: &MergeMethod| {
        let mut o = json!({"value": way, "label": pulls::method_label(*way)});
        if let Some(note) = pulls::method_note(*way, m.commits) {
            o["note"] = note.into();
        }
        o
    };
    let options: Vec<_> = m.methods.iter().map(option).collect();
    parts.push(
        json!({"part": "choice", "id": "how", "label": "How to merge", "value": first,
        "options": options}),
    );
    let mut branch = json!({"part": "switch", "id": "branch", "label": "Then delete the branch",
        "value": !s.how.keep_branch && m.keeps.is_none()});
    let mut with = json!({"head": d.head, "base": d.base, "number": d.number});
    match m.keeps.as_deref().and_then(|why| form::fit(why, 200)) {
        Some(why) => branch["disabled"] = why.into(),
        None => {
            with["branch"] = m.branch.clone().into();
            branch["note"] = form::fit(&m.branch, 300).into();
        }
    }
    parts.push(branch);
    let mut takes = vec!["how", "branch"];
    if s.worktree {
        let mut tree = json!({"part": "switch", "id": "worktree",
            "label": "Then remove the worktree", "value": !s.how.keep_worktree});
        if let Some(goes) = pulls::with_folders(&m.removes).and_then(|g| form::fit(&g, 300)) {
            with["goes"] = goes.clone().into();
            tree["note"] = goes.into();
        }
        parts.push(tree);
        takes.push("worktree");
    }
    let mut button = button("next", label, name, with);
    button["takes"] = json!(takes);
    parts.push(button);
}

/// The same for an agent's widget: to read, as only the user merges or pushes.
pub(crate) fn to_read(content: &mut Value) {
    if let Some(parts) = content["parts"].as_array_mut() {
        parts.retain(|p| {
            !matches!(p["part"].as_str(), Some("choice" | "switch"))
                && p["do"]["action"] != "command"
        });
        for row in parts
            .iter_mut()
            .filter_map(|p| p.get_mut("rows")?.as_array_mut())
        {
            // The user does not see the page of a log before it opens.
            for row in row.iter_mut() {
                let does = row.get_mut("do").and_then(Value::as_object_mut);
                does.map(|d| d.remove("page"));
            }
            for row in row.iter_mut().filter(|r| r["do"]["action"] == "command") {
                for key in ["id", "do", "label"] {
                    row.as_object_mut().map(|r| r.remove(key));
                }
            }
        }
    }
}

impl Store {
    pub(crate) fn pull_content(&self, thread: &ThreadId, rows: usize) -> Result<Value, ProtoError> {
        let none = json!({"title": {"text": "Pull request"}, "parts": []});
        // Most threads have none, and this runs at each change of one.
        let title: Option<String> = self
            .db
            .prepare_cached("SELECT pr_title FROM threads WHERE id = ?1 AND pr_url IS NOT NULL")
            .and_then(|mut s| {
                use rusqlite::OptionalExtension as _;
                s.query_row([&thread.0], |r| r.get(0)).optional()
            })
            .map_err(internal)?;
        let Some(title) = title else {
            return Ok(none);
        };
        let t = self.ctx(thread)?.thread;
        let Some(pr) = &t.pr else {
            return Ok(none);
        };
        let seen = self.pulls.of.get(thread);
        let push = self.replacing(&t)?;
        Ok(shows(&Shown {
            pr,
            title,
            d: seen
                .and_then(|s| s.details.as_ref())
                .filter(|d| d.url == pr.url),
            ahead: seen.map_or(0, |s| s.ahead),
            push: push.as_ref(),
            branch: t.branch.as_deref().unwrap_or_default(),
            worktree: matches!(t.workspace, Workspace::Worktree { .. }),
            how: self.how(),
            merging: self.tidy_of(thread).is_some_and(|t| t.merging.is_some()),
            rows,
        }))
    }

    /// What a force-push of the thread's branch would replace.
    fn replacing(&self, t: &Thread) -> Result<Option<Replaces>, ProtoError> {
        let mut all = self.rebases()?.into_iter();
        let last = all.rfind(|d| d.live && d.open.is_in(t));
        Ok(last.and_then(|d| d.open.push).filter(|p| !p.moved))
    }

    fn how(&self) -> How {
        let kept = self.config(HOW);
        kept.and_then(|k| serde_json::from_str(&k).ok())
            .unwrap_or_default()
    }

    // --- When the host is asked ---

    /// A look at the host begins: its number, for [`Store::pull_seen`].
    pub(crate) fn pull_look(&mut self) -> u64 {
        self.pulls.looks += 1;
        self.pulls.looks
    }

    /// What the host said at the look `look`, and how many commits are not pushed.
    pub(crate) fn pull_seen(
        &mut self,
        thread: &ThreadId,
        look: u64,
        d: &PullRequestDetails,
        ahead: u32,
    ) {
        if self.pulls.of.len() >= KEPT && !self.pulls.of.contains_key(thread) {
            let watched = self.widget_watches.threads();
            self.pulls.of.retain(|id, _| watched.contains(id));
        }
        let pr = self.ctx(thread).ok().and_then(|c| c.thread.pr);
        // Another one took its place meanwhile.
        if pr.as_ref().is_some_and(|pr| pr.url != d.url) {
            return;
        }
        let now = Instant::now();
        let seen = self.pulls.of.entry(thread.clone()).or_default();
        if look < seen.look {
            return;
        }
        // The host needs a moment after the last check to say that it can be merged.
        let ran = seen.details.as_ref().is_some_and(runs);
        let soon = runs(d) || ran || std::mem::take(&mut seen.again);
        seen.due = (d.state == PrState::Open).then(|| now + if soon { LOOK } else { SLOW_LOOK });
        (seen.look, seen.looked, seen.tried) = (look, Some(now), pr);
        seen.ahead = ahead;
        seen.details = Some(d.clone());
        self.pulls.news.notify_one();
        self.pull_changed(thread);
    }

    /// Write the widget of `thread` anew.
    pub(crate) fn pull_changed(&mut self, thread: &ThreadId) {
        if let Err(e) = self.follow_thread(thread) {
            eprintln!("widgets: {}", e.message);
        }
    }

    /// Git said how many commits of `thread` are not pushed.
    pub(crate) fn pull_ahead(&mut self, thread: &ThreadId, ahead: u32) {
        let seen = self.pulls.of.get_mut(thread);
        if let Some(seen) = seen.filter(|s| s.ahead != ahead) {
            seen.ahead = ahead;
            self.pull_changed(thread);
        }
    }

    /// The rebases of a project changed, or something else that none of its threads says.
    pub(crate) fn pulls_of_project(&mut self, project: &bunshn_protocol::ProjectId) {
        let ids: Vec<_> = self.pulls.of.keys().cloned().collect();
        for id in ids {
            if (self.ctx(&id)).is_ok_and(|c| c.thread.project_id == *project) {
                self.pull_changed(&id);
            }
        }
    }

    /// Apps look at `threads` now, which none did before.
    pub(crate) fn pulls_watched(&mut self, threads: &[ThreadId]) {
        let now = Instant::now();
        for id in threads {
            if let Some(seen) = self.pulls.of.get_mut(id)
                && seen.looked.is_none_or(|at| at + FRESH < now)
            {
                seen.due = Some(now);
            }
        }
        self.pulls.news.notify_one();
    }

    /// A thread changed: the next look may be due.
    pub(crate) fn pulls_heard(&self) {
        self.pulls.news.notify_one();
    }

    /// A client's request went through, or failed: what it means for the pull requests.
    pub(crate) fn pulls_after(&mut self, req: &Request, done: &Result<Response, ProtoError>) {
        let now = Instant::now();
        match req {
            // The checks begin again.
            Request::Push { thread_id } | Request::ForcePush { thread_id, .. } if done.is_ok() => {
                if let Some(seen) = self.pulls.of.get_mut(thread_id) {
                    (seen.again, seen.due) = (true, Some(now));
                }
            }
            Request::MergePullRequest { thread_id, .. }
            | Request::SetAutoMerge { thread_id, .. }
            | Request::MarkPullRequestReady { thread_id } => {
                if let Some(seen) = self.pulls.of.get_mut(thread_id) {
                    seen.due = match done {
                        Ok(_) => seen.due.map(|at| at.min(now + LOOK)),
                        // It is not as it was shown.
                        Err(_) => Some(now),
                    };
                }
                self.pull_changed(thread_id);
            }
            // It may show now what could not be seen.
            Request::ForgeSetToken { .. }
            | Request::ForgeSignInPoll { .. }
            | Request::ForgeSignOut { .. }
                if matches!(done, Ok(Response::Forges(_))) =>
            {
                for seen in self.pulls.of.values_mut() {
                    if seen.details.as_ref().is_none_or(|d| d.missing.is_some()) {
                        seen.due = Some(now);
                    }
                }
            }
            _ => return,
        }
        self.pulls.news.notify_one();
    }

    /// The threads to look at now, which count as being looked at from here on, and when to come
    /// back. Nobody looks at a thread that no app watches.
    fn pulls_due(&mut self, now: Instant) -> (Vec<ThreadId>, Option<Instant>) {
        let busy = self.pulls.of.values().filter(|s| s.asking).count();
        let mut free = AT_ONCE.saturating_sub(busy);
        let (mut go, mut next) = (Vec::new(), None::<Instant>);
        for id in self.widget_watches.threads() {
            let Some(pr) = self.ctx(&id).ok().and_then(|c| c.thread.pr) else {
                continue;
            };
            let seen = self.pulls.of.entry(id.clone()).or_default();
            if seen.asking {
                continue;
            }
            let known = seen.tried.as_ref() == Some(&pr)
                || seen.details.as_ref().is_some_and(|d| same(d, &pr));
            let due = match known {
                true => seen.due,
                false => Some(now),
            };
            match due {
                Some(at) if at <= now && free > 0 => {
                    (seen.asking, seen.tried) = (true, Some(pr));
                    free -= 1;
                    go.push(id);
                }
                // The end of a look wakes the others up.
                Some(at) if at <= now => {}
                Some(at) => next = Some(next.map_or(at, |n| n.min(at))),
                None => {}
            }
        }
        (go, next)
    }

    fn pull_looked(&mut self, thread: &ThreadId, from: Instant) {
        if let Some(seen) = self.pulls.of.get_mut(thread) {
            seen.asking = false;
            // Not reached: what was known stays, and a later look may do better.
            if seen.looked.is_none_or(|at| at < from) {
                seen.due = Some(Instant::now() + SLOW_LOOK);
            }
        }
        self.pulls.news.notify_one();
    }

    // --- What a press does ---

    /// What the action `act` of Bunshn's own widget of `thread` stands for. `press` names the press.
    pub(crate) fn pull_command(
        &self,
        thread: &ThreadId,
        act: &Value,
        entered: &BTreeMap<String, Value>,
        press: &str,
    ) -> Result<Doing, ProtoError> {
        let with = &act["with"];
        let text = |key: &str| with[key].as_str().unwrap_or_default().to_owned();
        let on = |key: &str| entered.get(key) == Some(&json!(true));
        let thread_id = thread.clone();
        let (mut ask, mut keep) = (None, None);
        let name = act["name"].as_str().unwrap_or_default();
        let req = match name {
            "push" => Request::Push { thread_id },
            "force-push" => {
                ask = Some(format!("Force-push?\n{}", text("says")));
                let expect = text("expect");
                Request::ForcePush { thread_id, expect }
            }
            "update" => Request::UpdateFromBase {
                thread_id,
                stash: false,
            },
            "ready" => Request::MarkPullRequestReady { thread_id },
            "fix-checks" => Request::PrepareCheckFix { thread_id },
            "auto-off" => Request::SetAutoMerge {
                thread_id,
                head: text("head"),
                how: None,
            },
            "merge" | "auto" => {
                let method = entered.get("how").cloned().unwrap_or_default();
                let method: MergeMethod =
                    serde_json::from_value(method).map_err(|_| bad("pick how to merge"))?;
                let branch = with["branch"].as_str();
                let how = MergeHow {
                    method,
                    base: text("base"),
                    delete_branch: branch.filter(|_| on("branch")).map(str::to_owned),
                    remove_worktree: on("worktree"),
                };
                let mut last = self.how();
                last.method = Some(method);
                if branch.is_some() {
                    last.keep_branch = !on("branch");
                }
                if entered.contains_key("worktree") {
                    last.keep_worktree = !on("worktree");
                }
                keep = Some(last);
                let auto = name == "auto";
                let head = text("head");
                ask = Some(merge_words(
                    with["number"].as_u64(),
                    &head,
                    &how,
                    with["goes"].as_str(),
                    auto,
                ));
                match auto {
                    true => Request::SetAutoMerge {
                        thread_id,
                        head,
                        how: Some(how),
                    },
                    false => Request::MergePullRequest {
                        thread_id,
                        head,
                        how,
                    },
                }
            }
            _ => return Err(bad("this Bunshn cannot do that")),
        };
        Ok(Doing {
            keep,
            ..Doing::new(thread, req, ask, press)
        })
    }
}

/// What the user says yes to.
fn merge_words(
    number: Option<u64>,
    head: &str,
    how: &MergeHow,
    goes: Option<&str>,
    auto: bool,
) -> String {
    let number = number.map_or(String::new(), |n| format!(" #{n}"));
    let when = if auto { " once it is ready" } else { "" };
    let commit = head.get(..7).unwrap_or(head);
    let mut out = format!(
        "Merge{number} into {}{}{when}?\n{}, at commit {commit}.",
        how.base,
        pulls::deletes(how),
        pulls::method_label(how.method),
    );
    if how.remove_worktree {
        let goes = goes.map_or(String::new(), |g| format!(" {g}"));
        out = format!("{out}\nThen removes the worktree{goes}.");
    }
    out
}

/// One button of a thread is at work, or waits for its turn; over when this is dropped. Until then
/// the same press again is refused. Any other has the lane of its request to keep the order.
struct Busy {
    store: Arc<Mutex<Store>>,
    of: (ThreadId, String),
}

impl Busy {
    fn new(store: &Arc<Mutex<Store>>, doing: &Doing) -> Result<Self, ProtoError> {
        let of = (doing.thread.clone(), doing.what.clone());
        if !lock(store).pulls.busy.insert(of.clone()) {
            return Err(bad("this button is still at work"));
        }
        Ok(Busy {
            store: store.clone(),
            of,
        })
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        lock(&self.store).pulls.busy.remove(&self.of);
    }
}

fn stashes(req: &Request) -> bool {
    matches!(
        req,
        Request::UpdateFromBase { stash: true, .. } | Request::BringIn { stash: true, .. }
    )
}

fn with_stash(req: &Request) -> Request {
    let mut req = req.clone();
    match &mut req {
        Request::UpdateFromBase { stash, .. }
        | Request::BringIn { stash, .. }
        | Request::TakeRemote { stash, .. } => *stash = true,
        _ => {}
    }
    req
}

/// A press that stands for a request, which waits for its turn as that one would.
pub(crate) struct Pressed {
    doing: Doing,
    _busy: Option<Busy>,
}

impl Pressed {
    pub fn req(&self) -> &Request {
        &self.doing.req
    }
}

pub(crate) enum Press {
    Said(WidgetPressed),
    Does(Box<Pressed>),
}

impl Core {
    /// Both halves of a press at once.
    #[cfg(test)]
    pub(crate) async fn press(
        &self,
        watch: &Watch,
        press: Pressing,
        may: impl Fn(&Request) -> Option<&'static str>,
    ) -> Result<Response, ProtoError> {
        match self.press_begins(watch, press, may)? {
            Press::Said(said) => Ok(Response::WidgetPressed(said)),
            Press::Does(pressed) => self.press_goes_on(watch, *pressed).await,
        }
    }

    /// `Request::PressWidget`, up to the request that it stands for. `may`: why a connection may not
    /// send a request, as the loop of it says for every request that comes in by itself.
    pub(crate) fn press_begins(
        &self,
        watch: &Watch,
        press: Pressing,
        may: impl Fn(&Request) -> Option<&'static str>,
    ) -> Result<Press, ProtoError> {
        let step = lock(&self.store).press_widget(watch, press)?;
        let doing = match step {
            Step::Say(said) => return Ok(Press::Said(said)),
            Step::Do(doing) => *doing,
        };
        // Before a question too: nobody is asked about what they may not do.
        if let Some(why) = may(&doing.req) {
            return Err(bad(why));
        }
        if let Some(text) = doing.ask {
            let confirm = watch.ask(doing.what);
            let ask = WidgetPressed::Ask { text, confirm };
            return Ok(Press::Said(ask));
        }
        let _busy = match doing.folder {
            Some(_) => None,
            None => Some(Busy::new(&self.store, &doing)?),
        };
        Ok(Press::Does(Box::new(Pressed { doing, _busy })))
    }

    /// The rest of it, in the lane of its request.
    pub(crate) async fn press_goes_on(
        &self,
        watch: &Watch,
        pressed: Pressed,
    ) -> Result<Response, ProtoError> {
        let Pressed { doing, _busy } = pressed;
        if let (Some(folder), Request::RunScript { shell, script, .. }) =
            (&doing.folder, &doing.req)
        {
            let (folder, shell, script) = (folder.clone(), *shell, script.clone());
            let (runs, thread) = (self.terminals.runs.clone(), doing.thread);
            self.blocking_ok(move |_| runs.begin_script(&thread, shell, &script, Some(&folder)))
                .await?;
            return Ok(Response::WidgetPressed(WidgetPressed::Done));
        }
        if let Some(how) = doing.keep {
            let how = json!(how).to_string();
            lock(&self.store).set_config(HOW, Some(&how))?;
        }
        let said = match self.client_asks(doing.req.clone()).await? {
            Response::CheckFix { text, files } => WidgetPressed::Put { text, files },
            Response::Sync(out) => self.pull_synced(watch, doing.what, &doing.req, out)?,
            Response::Branches(names) => WidgetPressed::Choose {
                text: format!("Kept as a branch: {}", names.concat()),
                ways: Vec::new(),
            },
            _ => WidgetPressed::Done,
        };
        Ok(Response::WidgetPressed(said))
    }

    /// How an update ended, and the ways on from there. `what` names the press.
    fn pull_synced(
        &self,
        watch: &Watch,
        what: String,
        req: &Request,
        out: SyncOutcome,
    ) -> Result<WidgetPressed, ProtoError> {
        let thread = req.thread_id().cloned().unwrap_or(ThreadId(String::new()));
        let by = |method| {
            Next::Run(Box::new(Request::BringIn {
                thread_id: thread.clone(),
                what: MergeOf::Base,
                method,
                stash: stashes(req),
            }))
        };
        let (text, ways) = match out {
            SyncOutcome::Done => return Ok(WidgetPressed::Done),
            SyncOutcome::Blocked(files) => {
                const SHOWN: usize = 20;
                let store = lock(&self.store);
                let name = |f: &bunshn_protocol::InTheWay| {
                    let of = f.thread.as_ref().and_then(|t| store.ctx(t).ok());
                    let path = form::fit(&f.file.path, 300).unwrap_or_default();
                    match of.and_then(|c| form::fit(&c.thread.title, 100)) {
                        Some(of) => format!("{path} (changed in \u{201c}{of}\u{201d})"),
                        None => path,
                    }
                };
                let mut lines = vec![match files.len() {
                    1 => "1 changed file is in the way:".to_owned(),
                    n => format!("{n} changed files are in the way:"),
                }];
                lines.extend(files.iter().take(SHOWN).map(name));
                if files.len() > SHOWN {
                    lines.push(format!("and {} more", files.len() - SHOWN));
                }
                lines.push("Stashed changes come back right after.".into());
                let commit = json!({"tool": "commit", "then": "update"});
                let ways = vec![
                    ("Stash and update", Next::Run(Box::new(with_stash(req)))),
                    ("Commit\u{2026}", Next::Open(commit)),
                ];
                (lines.join("\n"), ways)
            }
            SyncOutcome::Conflicts(files) => {
                let names: Vec<_> = files.iter().take(5).map(String::as_str).collect();
                let more = match files.len() - names.len() {
                    0 => String::new(),
                    n => format!(" and {n} more"),
                };
                let text = format!(
                    "Both sides changed {}{more}. Nothing was changed here: solve the conflicts in \
                     the chat.",
                    names.join(", ")
                );
                (text, Vec::new())
            }
            SyncOutcome::OnRemote(ask) => {
                let gets = match ask.commits {
                    1 => "gets a new id for its commit".to_owned(),
                    n => format!("gets new ids for its {}", pulls::commits(n)),
                };
                let text = format!(
                    "Rebase a branch that is already on {remote}?\n{branch} {gets}. Your next push \
                     must then replace the {there} on {remote}/{branch}.\nThe checks of the pull \
                     request run again, and its reviews may lose their place. Anyone with a copy \
                     has to fetch it anew.",
                    remote = ask.remote,
                    branch = ask.branch,
                    there = pulls::commits(ask.on_remote),
                );
                let ways = vec![
                    ("Rebase", by(UpdateMethod::Rebase)),
                    ("Merge this time", by(UpdateMethod::Merge)),
                ];
                (text, ways)
            }
            SyncOutcome::Replaced(own) => {
                let (only, them) = match own {
                    1 => ("is", "it"),
                    _ => ("are", "them"),
                };
                let text = format!(
                    "The branch was replaced on the remote.\n{} {only} only here. Keep {them} as a \
                     new branch, and take the remote's version in this one.",
                    pulls::commits(own)
                );
                let take = Request::TakeRemote {
                    thread_id: thread.clone(),
                    stash: stashes(req),
                };
                let ways = vec![("Keep mine as a branch", Next::Run(Box::new(take)))];
                (text, ways)
            }
        };
        let asked: Vec<_> = (ways.into_iter())
            .map(|(label, next)| (label.to_owned(), next))
            .collect();
        let ways = watch.ask_ways(&what, asked);
        Ok(WidgetPressed::Choose { text, ways })
    }

    /// Ask the hosts about the pull requests that an app looks at, when that is due. Nothing runs
    /// while none is.
    pub(crate) async fn follow_pulls(self: Arc<Self>) {
        let news = lock(&self.store).pulls.news.clone();
        loop {
            let (go, next) = lock(&self.store).pulls_due(Instant::now());
            for id in go {
                let core = self.clone();
                tokio::spawn(async move {
                    let from = Instant::now();
                    let _ = core.look_at_pull(id.clone()).await;
                    lock(&core.store).pull_looked(&id, from);
                });
            }
            match next {
                None => news.notified().await,
                Some(at) => tokio::select! {
                    _ = tokio::time::sleep_until(at.into()) => {}
                    _ = news.notified() => {}
                },
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use bunshn_client::widgets::{Kind, View};
    use bunshn_protocol::{MergeState, WidgetScope};

    use super::*;

    fn check(n: usize, state: CheckState) -> CheckRun {
        CheckRun {
            log: Some(n.to_string()),
            name: format!("test {n}"),
            state,
            started_at: Some(1_700_000_001_000),
            finished_at: (state != CheckState::Running).then_some(1_700_000_066_000),
            url: Some(format!("https://host/{n}")),
        }
    }

    fn details(states: &[CheckState]) -> PullRequestDetails {
        PullRequestDetails {
            url: "https://host/pull/42".into(),
            number: Some(42),
            state: PrState::Open,
            draft: false,
            title: "Add a setting".into(),
            base: "main".into(),
            head: "3f9c21a77".into(),
            checks: states
                .iter()
                .enumerate()
                .map(|(n, s)| check(n, *s))
                .collect(),
            missing: None,
            merge: None,
        }
    }

    /// One that its host merges in two ways, if `change` leaves it at that.
    pub(crate) fn mergeable(
        states: &[CheckState],
        change: fn(&mut MergeState),
    ) -> PullRequestDetails {
        let mut merge = MergeState {
            methods: vec![MergeMethod::Squash, MergeMethod::Merge],
            commits: Some(3),
            branch: "bunshn/retry".into(),
            ..MergeState::default()
        };
        change(&mut merge);
        PullRequestDetails {
            merge: Some(merge),
            ..details(states)
        }
    }

    fn info(d: &PullRequestDetails) -> PrInfo {
        PrInfo {
            url: d.url.clone(),
            number: d.number,
            state: d.state,
            checks: d.counts(),
        }
    }

    fn content(d: &PullRequestDetails, ahead: u32, change: fn(&mut Shown<'_>)) -> Value {
        let pr = info(d);
        let mut s = Shown {
            pr: &pr,
            title: String::new(),
            d: Some(d),
            ahead,
            push: None,
            branch: "bunshn/retry",
            worktree: true,
            how: How::default(),
            merging: false,
            rows: ROWS[0],
        };
        change(&mut s);
        form::check(&shows(&s), true).unwrap()
    }

    fn view(content: &Value) -> View {
        let acts = form::acts(content, &form::Acts::new(), || Ok::<_, ()>(1)).unwrap();
        form::read(&form::filled(content, &acts).to_string())
    }

    fn pressed(v: &View) -> Vec<String> {
        let label = |l: &form::Line| Some(l.press.as_ref()?.label.clone());
        v.lines.iter().filter_map(label).collect()
    }

    /// Each state shows what can be done in it, and nothing else.
    #[test]
    fn it_offers_what_its_state_allows() {
        use CheckState::{Failed, Passed, Running};
        let merged = PullRequestDetails {
            state: PrState::Merged,
            ..details(&[Failed])
        };
        let signed_out = PullRequestDetails {
            missing: Some("Sign in to host to see its checks".into()),
            ..details(&[])
        };
        let draft = PullRequestDetails {
            draft: true,
            ..mergeable(&[Passed], |_| {})
        };
        let blocked = mergeable(&[Passed], |m| m.blocked = Some("1 review needed".into()));
        let conflict = mergeable(&[Passed], |m| {
            m.blocked = Some("Conflicts with main".into());
            m.update = true;
        });
        for (d, ahead, shown) in [
            (details(&[Passed, Running]), 0, vec![]),
            (
                details(&[Failed, Passed]),
                1,
                vec!["Log", "Push", "Fix failing check"],
            ),
            (signed_out, 0, vec!["Git settings"]),
            (merged, 1, vec![]),
            (mergeable(&[Passed], |_| {}), 0, vec!["Merge"]),
            (mergeable(&[Passed], |_| {}), 2, vec!["Push"]),
            (mergeable(&[Running], |_| {}), 0, vec![]),
            (
                mergeable(&[Running], |m| m.auto = Some(false)),
                0,
                vec!["Merge when ready"],
            ),
            (
                mergeable(&[Running], |m| m.auto = Some(true)),
                0,
                vec!["Cancel"],
            ),
            (blocked, 0, vec![]),
            (conflict, 0, vec!["Update from main"]),
            (draft, 0, vec!["Mark as ready"]),
        ] {
            let made = content(&d, ahead, |_| {});
            assert_eq!(pressed(&view(&made)), shown, "{d:?}");
            // An agent's widget of it is to read.
            let mut theirs = shows_to_agent(&d, ahead);
            to_read(&mut theirs);
            let theirs = view(&form::check(&theirs, false).unwrap());
            let may = ["Log", "Git settings"];
            assert!(pressed(&theirs).iter().all(|l| may.contains(&l.as_str())));
            assert!(theirs.lines.iter().all(|l| l.kind != Kind::Choice));
        }
    }

    fn shows_to_agent(d: &PullRequestDetails, ahead: u32) -> Value {
        shows(&Shown {
            pr: &info(d),
            title: String::new(),
            d: Some(d),
            ahead,
            push: None,
            branch: "",
            worktree: true,
            how: How::default(),
            merging: true,
            rows: 50,
        })
    }

    #[test]
    fn it_says_all_that_the_card_said() {
        use CheckState::{Failed, Passed, Running, Skipped};
        let states = [&[Failed, Running][..], &[Passed; 6], &[Skipped; 2]].concat();
        let mut d = mergeable(&states, |m| m.keeps = Some("not made by Bunshn".into()));
        d.draft = true;
        let v = view(&content(&d, 0, |s| s.merging = true));
        assert_eq!(
            (&*v.title, &*v.fact, v.finished),
            ("Add a setting #42", "1 of 8 checks failed", false)
        );
        let says: Vec<_> = v.lines.iter().map(|l| (&*l.title, &*l.note)).collect();
        for line in [
            ("into main \u{b7} draft", ""),
            ("test 0", "1m 5s"),
            ("test 1", ""),
            ("6 passed", ""),
            ("2 skipped", ""),
            ("The host is still merging it", ""),
        ] {
            assert!(says.contains(&line), "{line:?} is not in {says:?}");
        }
        let d = mergeable(&[Passed], |m| {
            m.keeps = Some("not made by Bunshn".into());
            m.removes = vec!["target/".into(), "web/node_modules/".into()];
        });
        let v = view(&content(&d, 0, |s| {
            s.how.method = Some(MergeMethod::Merge);
            s.how.keep_worktree = true;
        }));
        let of = |id: &str| v.lines.iter().find(|l| l.id == id).unwrap();
        assert_eq!(of("how").value, "Merge");
        assert_eq!(of("how").options[1].note, "keeps all 3");
        assert_eq!(
            (&*of("branch").value, &*of("branch").locked),
            ("false", "not made by Bunshn")
        );
        assert_eq!(
            (&*of("worktree").value, &*of("worktree").note),
            ("false", "with target/, web/node_modules/")
        );
        // A way that the repository does not allow any more is not picked.
        let v = view(&content(&d, 0, |s| {
            s.how.method = Some(MergeMethod::Rebase)
        }));
        assert_eq!(
            v.lines.iter().find(|l| l.id == "how").unwrap().value,
            "Squash"
        );
    }

    /// Others name the checks and the title, and give the addresses.
    #[test]
    fn what_others_wrote_breaks_nothing() {
        let mut d = mergeable(&[CheckState::Failed; 2], |m| {
            m.blocked = Some("x".repeat(5000));
            m.branch = "b".repeat(900);
        });
        d.title = format!("\u{202e}{}", "t\n".repeat(900));
        d.base = "a".repeat(900);
        d.missing = Some("m".repeat(900));
        d.checks[0].name = "\u{200b}".into();
        d.checks[0].url = Some("https://github.com@evil.example/x".into());
        (d.checks[1].log, d.checks[1].url) = (None, Some("javascript:x".into()));
        let v = view(&content(&d, 3, |_| {}));
        assert_eq!(
            pressed(&v),
            ["Log", "Git settings", "Push", "Fix failing checks"]
        );
        d.checks.clear();
        d.merge.as_mut().unwrap().blocked = None;
        content(&d, 0, |_| {});
    }

    #[test]
    fn a_time_that_cannot_be_is_left_out() {
        let mut d = details(&[CheckState::Running, CheckState::Failed]);
        d.checks[0].started_at = Some(5);
        (d.checks[1].started_at, d.checks[1].finished_at) = (Some(i64::MAX), Some(i64::MIN));
        let v = view(&content(&d, 0, |_| {}));
        assert!(
            v.lines
                .iter()
                .all(|l| l.since.is_none() && l.note.is_empty())
        );
    }

    /// The widget is written anew at each change of a thread, so this must not take long.
    #[test]
    fn two_hundred_checks_are_quick_and_fit() {
        use CheckState::{Failed, Passed, Running, Skipped};
        for states in [
            vec![Passed; 200],
            vec![Failed; 200],
            [vec![Failed; 60], vec![Running; 60], vec![Passed; 80]].concat(),
            vec![Skipped; 200],
        ] {
            let d = mergeable(&states, |_| {});
            // The fastest of them: the others also say how busy the machine was.
            let mut made = Value::Null;
            let mut each = Duration::MAX;
            for _ in 0..20 {
                let from = Instant::now();
                made = content(&d, 0, |_| {});
                view(&made);
                each = each.min(from.elapsed());
            }
            println!("{each:?}, {} bytes", made.to_string().len());
            assert!(each < Duration::from_millis(50), "{each:?}");
        }
    }

    struct Rig {
        s: Store,
        thread: ThreadId,
        watch: Arc<Watch>,
    }

    impl Rig {
        fn new() -> Self {
            let dir = crate::temp::temp_dir("pull-widget");
            let mut s = Store::open(&dir.join("t.db")).unwrap();
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let watch = s.watch_widgets();
            let thread = p.default_thread_id;
            s.set_pr(&thread, "https://host/pull/42", Some(42), "Retry")
                .unwrap();
            Rig { s, thread, watch }
        }

        fn watch(&mut self, on: bool) {
            let scopes: Vec<WidgetScope> = match on {
                true => vec![form::of_thread(&self.thread)],
                false => vec![],
            };
            let watch = self.watch.clone();
            self.s.get_widgets(&watch, scopes, vec![]).unwrap();
        }

        /// The host answers.
        fn seen(&mut self, d: &PullRequestDetails) {
            let (look, from) = (self.s.pull_look(), Instant::now());
            let thread = self.thread.clone();
            self.s
                .set_pr_state(&thread, d.state, &d.title, d.counts())
                .unwrap();
            self.s.pull_seen(&thread, look, d, 0);
            self.s.pull_looked(&thread, from);
        }

        fn due(&mut self, after: Duration) -> bool {
            !self.s.pulls_due(Instant::now() + after).0.is_empty()
        }
    }

    const SOON: Duration = Duration::from_secs(1);

    /// As often as the card did, and only while an app looks at the thread.
    #[test]
    fn the_host_is_asked_only_while_an_app_watches() {
        use CheckState::{Passed, Running};
        let mut rig = Rig::new();
        assert!(!rig.due(SLOW_LOOK * 9), "nobody looks at it");
        rig.watch(true);
        assert!(rig.due(Duration::ZERO), "never asked");
        assert!(!rig.due(SLOW_LOOK * 9), "one at a time");
        rig.seen(&details(&[Running]));
        assert!(!rig.due(LOOK - SOON));
        assert!(rig.due(LOOK));
        // Once more soon after the last check, as the host needs a moment, then seldom.
        rig.seen(&details(&[Passed]));
        assert!(!rig.due(LOOK - SOON) && rig.due(LOOK));
        rig.seen(&details(&[Passed]));
        assert!(!rig.due(SLOW_LOOK - SOON) && rig.due(SLOW_LOOK));
        rig.seen(&details(&[Passed]));
        // To ask for the widgets again is no reason, nor is to come back at once.
        rig.watch(true);
        rig.watch(false);
        assert!(!rig.due(SLOW_LOOK * 9), "nobody looks at it");
        rig.watch(true);
        assert!(!rig.due(SOON));
        // The thread says something else than what was seen.
        let thread = rig.thread.clone();
        let running = details(&[Running]).counts();
        rig.s
            .set_pr_state(&thread, PrState::Open, "", running)
            .unwrap();
        assert!(rig.due(Duration::ZERO));
        // It fails: seldom.
        rig.s.pulls.of.get_mut(&thread).unwrap().looked = None;
        rig.s.pull_looked(&thread, Instant::now());
        assert!(!rig.due(SLOW_LOOK - SOON) && rig.due(SLOW_LOOK + SOON));
        // A push starts the checks again.
        rig.seen(&details(&[Passed]));
        rig.seen(&details(&[Passed]));
        let push = Request::Push {
            thread_id: thread.clone(),
        };
        rig.s.pulls_after(&push, &Ok(Response::Ok));
        assert!(rig.due(Duration::ZERO));
        rig.seen(&details(&[Passed]));
        assert!(rig.due(LOOK));
        // Merged: no more.
        let merged = PullRequestDetails {
            state: PrState::Merged,
            ..details(&[])
        };
        rig.seen(&merged);
        assert!(!rig.due(SLOW_LOOK * 9));
        // The app goes away without a word.
        rig.seen(&details(&[Running]));
        rig.watch = rig.s.watch_widgets();
        assert!(!rig.due(SLOW_LOOK));
    }

    /// Long names and addresses: it says less then, and the other widgets stay.
    #[test]
    fn a_pull_request_of_any_size_fits() {
        let mut rig = Rig::new();
        let thread = rig.thread.clone();
        let mut d = mergeable(&[CheckState::Failed; 60], |_| {});
        for (n, c) in d.checks.iter_mut().enumerate() {
            c.name = "\u{8a66}".repeat(200);
            c.url = Some(format!("https://host/{n}/{}", "a".repeat(1500)));
        }
        d.checks[0].url = Some("https://host/\u{200b}".into());
        rig.seen(&d);
        rig.s.follow_thread(&thread).unwrap();
        let watch = rig.s.watch_widgets();
        let press = press(&mut rig.s, &watch, "fix", None);
        assert!(rig.s.press_widget(&watch, press).is_ok());
    }

    /// An agent's card shows a log, but no address that the user did not see.
    #[test]
    fn an_agents_card_has_no_pages_of_logs() {
        let d = mergeable(&[CheckState::Failed], |_| {});
        let mut made = content(&d, 0, |_| {});
        assert!(made.to_string().contains("\"page\""));
        to_read(&mut made);
        let made = form::check(&made, false).unwrap();
        assert!(made.to_string().contains("\"log\""));
    }

    #[tokio::test]
    async fn a_pull_request_that_comes_later_is_looked_at() {
        let mut rig = Rig::new();
        let thread = rig.thread.clone();
        rig.s
            .db
            .execute("UPDATE threads SET pr_url = NULL", [])
            .unwrap();
        rig.watch(true);
        let news = rig.s.pulls.news.clone();
        let soon = async |news: &Notify| {
            let wait = tokio::time::timeout(Duration::from_millis(50), news.notified());
            wait.await.is_ok()
        };
        while soon(&news).await {}
        assert!(!rig.due(SLOW_LOOK * 9));
        rig.s
            .set_pr(&thread, "https://host/1", Some(1), "One")
            .unwrap();
        assert!(soon(&news).await, "the loop sleeps on");
        assert!(rig.due(Duration::ZERO));
        // Another one comes while the host is asked about the first.
        let look = rig.s.pull_look();
        rig.s
            .set_pr(&thread, "https://host/2", Some(2), "Two")
            .unwrap();
        let first = PullRequestDetails {
            url: "https://host/1".into(),
            ..details(&[])
        };
        rig.s.pull_seen(&thread, look, &first, 0);
        rig.s.pull_looked(&thread, Instant::now());
        assert!(rig.due(Duration::ZERO));
    }

    #[test]
    fn an_answer_that_comes_late_changes_nothing() {
        let mut rig = Rig::new();
        let old = rig.s.pull_look();
        let mut d = details(&[CheckState::Passed]);
        d.base = "next".into();
        rig.seen(&d);
        let thread = rig.thread.clone();
        rig.s.pull_seen(&thread, old, &details(&[]), 0);
        let now = rig.s.pull_content(&thread, 50).unwrap();
        assert_eq!(now["parts"][0]["text"], "into next");
    }

    #[test]
    fn the_user_reads_what_a_yes_does() {
        let how = MergeHow {
            method: MergeMethod::Squash,
            base: "main".into(),
            delete_branch: Some("bunshn/retry".into()),
            remove_worktree: true,
        };
        assert_eq!(
            merge_words(Some(42), "3f9c21a77", &how, Some("with target/"), false),
            "Merge #42 into main and delete bunshn/retry?\nSquash and merge, at commit 3f9c21a.\n\
             Then removes the worktree with target/."
        );
        let keeps = MergeHow {
            delete_branch: None,
            remove_worktree: false,
            ..how
        };
        assert_eq!(
            merge_words(None, "ab", &keeps, Some("with target/"), true),
            "Merge into main once it is ready?\nSquash and merge, at commit ab."
        );
    }

    fn press(s: &mut Store, watch: &Watch, part: &str, confirm: Option<String>) -> Pressing {
        let scope = watch_scope(s);
        let all = s.get_widgets(watch, vec![scope], vec![]).unwrap();
        let Response::Widgets(all) = all else {
            panic!("{all:?}")
        };
        let w = &all.list[0];
        let v = form::read(&w.content);
        let mut all = v.lines.iter().filter_map(|l| l.press.clone());
        let press = all.find(|p| p.part == part).expect(part);
        Pressing {
            id: w.id.clone(),
            part: part.into(),
            act: press.act,
            values: v.values(&press, &form::Picks::new()),
            confirm,
            thread: None,
        }
    }

    fn watch_scope(s: &Store) -> WidgetScope {
        let all = s.threads().unwrap();
        form::of_thread(&all.iter().find(|t| t.pr.is_some()).unwrap().id)
    }

    /// Each button is a request that a client could send itself, for what was on show.
    #[test]
    fn each_press_stands_for_its_request() {
        use CheckState::{Failed, Passed, Running};
        let mut rig = Rig::new();
        let id = rig.thread.clone();
        let auto = |on| {
            let mut d = mergeable(&[Running], |_| {});
            d.merge.as_mut().unwrap().auto = Some(on);
            d
        };
        let how = MergeHow {
            method: MergeMethod::Squash,
            base: "main".into(),
            delete_branch: Some("bunshn/retry".into()),
            remove_worktree: false,
        };
        let head = "3f9c21a77".to_owned();
        let draft = PullRequestDetails {
            draft: true,
            ..mergeable(&[Passed], |_| {})
        };
        let thread_id = id.clone();
        for (d, part, req, asks) in [
            (
                mergeable(&[Passed], |_| {}),
                "next",
                Request::MergePullRequest {
                    thread_id: id.clone(),
                    head: head.clone(),
                    how: how.clone(),
                },
                true,
            ),
            (
                auto(false),
                "next",
                Request::SetAutoMerge {
                    thread_id: id.clone(),
                    head: head.clone(),
                    how: Some(how),
                },
                true,
            ),
            (
                auto(true),
                "next",
                Request::SetAutoMerge {
                    thread_id: id.clone(),
                    head,
                    how: None,
                },
                false,
            ),
            (
                draft,
                "next",
                Request::MarkPullRequestReady {
                    thread_id: id.clone(),
                },
                false,
            ),
            (
                mergeable(&[Passed], |m| m.update = true),
                "next",
                Request::UpdateFromBase {
                    thread_id: id.clone(),
                    stash: false,
                },
                false,
            ),
            (
                details(&[Failed]),
                "fix",
                Request::PrepareCheckFix { thread_id },
                false,
            ),
        ] {
            rig.seen(&d);
            let watch = rig.watch.clone();
            let p = press(&mut rig.s, &watch, part, None);
            let Ok(Step::Do(doing)) = rig.s.press_widget(&watch, p) else {
                panic!("nothing to do for {req:?}")
            };
            assert_eq!((&doing.req, doing.ask.is_some()), (&req, asks));
        }
        // A settled thread's pull request can still be merged, as before there were widgets.
        rig.s
            .db()
            .execute("UPDATE threads SET settled_at = 1", [])
            .unwrap();
        rig.seen(&mergeable(&[Passed], |_| {}));
        let watch = rig.watch.clone();
        let p = press(&mut rig.s, &watch, "next", None);
        assert!(matches!(rig.s.press_widget(&watch, p), Ok(Step::Do(_))));
    }

    /// One without any agent.
    pub(crate) async fn server(dir: &std::path::Path) -> crate::Server {
        let none = Some(dir.join("no-agent"));
        crate::Server::start(crate::Config {
            data_dir: dir.join("data"),
            addr: "127.0.0.1:0".parse().unwrap(),
            claude_bin: none.clone(),
            claude_home: None,
            opencode_bin: none.clone(),
            opencode_acp: true,
            codex_bin: none.clone(),
            grok_bin: none.clone(),
            antigravity_bin: none.clone(),
            github_api: Some(String::new()),
            forge_clients: Vec::new(),
            mcp_bin: none.clone(),
            lsp_bin: none,
            timeouts: Default::default(),
        })
        .await
        .unwrap()
    }

    /// A connection that may not send the request is not asked either, and its yes is none.
    #[tokio::test]
    async fn a_press_needs_the_right_of_its_request() {
        let dir = crate::temp::temp_dir("pull-rights");
        let server = server(&dir).await;
        let core = &server.core;
        let watch = {
            let mut s = lock(&core.store);
            let path = dir.to_string_lossy().into_owned();
            let Response::Project(p) = s.handle(Request::AddProject { path }).unwrap() else {
                panic!("project")
            };
            let thread = p.default_thread_id;
            s.set_pr(&thread, "https://host/pull/42", Some(42), "Retry")
                .unwrap();
            let look = s.pull_look();
            let d = mergeable(&[], |_| {});
            s.pull_seen(&thread, look, &d, 0);
            s.watch_widgets()
        };
        let next = |yes| press(&mut lock(&core.store), &watch, "next", yes);
        let refuses = |req: &Request| {
            assert!(matches!(req, Request::MergePullRequest { .. }), "{req:?}");
            Some("not from this phone")
        };
        let said = core.press(&watch, next(None), refuses).await;
        assert_eq!(said.unwrap_err().message, "not from this phone");
        let asked = core.press(&watch, next(None), |_| None).await;
        let Ok(Response::WidgetPressed(WidgetPressed::Ask { confirm, .. })) = asked else {
            panic!("{asked:?}")
        };
        let said = core.press(&watch, next(Some(confirm)), refuses).await;
        assert_eq!(said.unwrap_err().message, "not from this phone");
        // No agent has a tool that presses.
        let tools = crate::widgets::tools();
        let names: Vec<_> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
        let known = [
            "widget_list",
            "widget_put",
            "widget_configure",
            "widget_remove",
        ];
        assert_eq!(names, known);
        server.shutdown().await;
    }
}
