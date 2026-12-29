//! What works below a chat: its sub-threads, the helpers of its harness (its own sub-agents) and
//! the commands that run on in the background. One row for all of them, in one order, and the one
//! line that says what the chat does now: the same in every Bunshn app.

use std::collections::{HashMap, HashSet};

use bunshn_protocol::{
    Goal, GoalStatus, HelperNow, LimitStop, Project, Provider, Role, Run, Thread, ThreadId,
    ThreadOrigin, ThreadStatus, Timeline, Workspace,
};
use serde_json::Value;

use crate::goals;
use crate::reports::age;
use crate::words::{Described, field, one_line, own_tool};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    SubThread,
    Helper,
    Command,
}

impl Kind {
    pub const ALL: [Kind; 3] = [Kind::SubThread, Kind::Helper, Kind::Command];

    pub fn icon(self) -> &'static str {
        match self {
            Kind::SubThread => "split",
            Kind::Helper => "bot",
            Kind::Command => "terminal",
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Kind::SubThread => "Sub-thread",
            Kind::Helper => "Helper",
            Kind::Command => "Command",
        }
    }

    /// `1 helper`, `2 sub-threads`.
    pub fn count(self, n: usize) -> String {
        let s = if n == 1 { "" } else { "s" };
        format!("{n} {}{s}", self.word().to_lowercase())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Working,
    NeedsYou,
    /// Something under it needs the user.
    Below,
    Done,
    Failed,
    Stopped,
    /// It is over, and how it ended is not known here.
    Ended,
}

impl State {
    pub fn over(self) -> bool {
        matches!(
            self,
            State::Done | State::Failed | State::Stopped | State::Ended
        )
    }
}

/// What a row is of, and with that what it opens.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Of {
    Thread(ThreadId),
    /// The step that called it.
    Helper(String),
    Command(u64),
}

/// One row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worker {
    pub of: Of,
    /// The thread it works for.
    pub under: ThreadId,
    pub title: String,
    pub state: State,
    /// When it was started, which stays: its place among the others; Unix ms.
    pub start: i64,
    /// When it began, or its latest turn, or since when it asks; Unix ms.
    pub began: Option<i64>,
    pub ended: Option<i64>,
    /// How it differs from the chat above: "Codex", "own worktree".
    pub apart: Vec<String>,
    /// What it does now, its result, or why it failed.
    pub line: String,
}

impl Worker {
    pub fn kind(&self) -> Kind {
        match self.of {
            Of::Thread(_) => Kind::SubThread,
            Of::Helper(_) => Kind::Helper,
            Of::Command(_) => Kind::Command,
        }
    }

    /// "Sub-thread · Codex".
    pub fn about(&self) -> String {
        let mut out = self.kind().word().to_owned();
        for a in &self.apart {
            out = format!("{out} · {a}");
        }
        out
    }

    /// How long it has worked, or how long ago that was over; empty if that is not known.
    pub fn time(&self, now: i64) -> String {
        match self.state.over() {
            true => self.ended.map_or(String::new(), |at| age(at, now)),
            false => self.worked(now),
        }
    }

    /// How long it has worked, or did; empty if that is not known.
    pub fn worked(&self, now: i64) -> String {
        let end = match self.state.over() {
            true => self.ended,
            false => Some(now),
        };
        match (self.began, end) {
            (Some(from), Some(to)) => goals::time((to - from).max(0)),
            _ => String::new(),
        }
    }

    /// Its place among others. Two may have started in the same moment.
    fn place(&self) -> (i64, String) {
        (self.start, format!("{:?}", self.of))
    }

    pub fn thread(&self) -> Option<&ThreadId> {
        match &self.of {
            Of::Thread(id) => Some(id),
            _ => None,
        }
    }
}

/// Whether a thread is delegated work. A fork went its own way and a side chat only answers.
pub fn is_worker(t: &Thread) -> bool {
    t.parent_id.is_some() && !matches!(t.origin, Some(ThreadOrigin::Fork | ThreadOrigin::Side))
}

/// What a thread under another is, if it is no worker: its icon and word.
pub fn beside(t: &Thread) -> Option<(&'static str, &'static str)> {
    match t.origin {
        Some(ThreadOrigin::Fork) => Some(("git-fork", "Fork")),
        Some(ThreadOrigin::Side) => Some(("message-circle", "Side chat")),
        _ => None,
    }
}

/// The sub-threads below `top`, at any depth, each after the thread it works for and with that.
pub fn under<'a>(top: &'a Thread, threads: &'a [Thread]) -> Vec<(&'a Thread, &'a Thread)> {
    let mut out: Vec<(&Thread, &Thread)> = Vec::new();
    let mut seen = HashSet::from([&top.id]);
    let mut next = Some(top);
    let mut at = 0;
    while let Some(up) = next {
        let its = |t: &&Thread| t.parent_id.as_ref() == Some(&up.id) && is_worker(t);
        // A server may say anything, also a circle.
        let its = threads.iter().filter(its).filter(|t| seen.insert(&t.id));
        out.extend(its.map(|t| (t, up)));
        next = out.get(at).map(|(t, _)| *t);
        at += 1;
    }
    out
}

/// The sub-threads deeper below `top` that work or ask. The app needs their chats as those of the
/// direct ones, to say what they do and for how long; [`Load`] says how much of them.
pub fn busy_deeper<'a>(top: &'a Thread, threads: &'a [Thread]) -> Vec<&'a Thread> {
    let all = under(top, threads).into_iter();
    all.filter(|(t, up)| up.id != top.id && t.status != ThreadStatus::Idle)
        .map(|(t, _)| t)
        .collect()
}

/// How much of a sub-thread's chat the app has, or needs, while a chat above it is open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Load {
    /// The newest message only. With the turns that is all a card shows of a settled one: its
    /// state, time, place and reply.
    Reply,
    /// The newest page.
    Page,
}

impl Load {
    /// What a sub-thread needs. `opened`: the user looks at its own chat.
    pub fn of(t: &Thread, opened: bool) -> Self {
        match t.settled_at.is_some() && t.status == ThreadStatus::Idle && !opened {
            true => Load::Reply,
            false => Load::Page,
        }
    }

    /// What to ask for now, if that is more than the app `has` or has asked for.
    pub fn due(t: &Thread, opened: bool, has: Option<Self>) -> Option<Self> {
        let needs = Self::of(t, opened);
        (has < Some(needs)).then_some(needs)
    }

    /// The `limit` of its `GetTimelinePage`, where a page has so many messages.
    pub fn limit(self, page: u32) -> u32 {
        match self {
            Load::Reply => 1,
            Load::Page => page,
        }
    }

    /// Whether `t`, which was asked for with [`Self::limit`], has what the card shows. If not,
    /// the page is needed after all: a note came after the reply, say.
    pub fn is_enough(self, t: &Timeline) -> bool {
        let last = t.messages.last();
        self == Load::Page || last.is_some_and(|m| m.role == Role::Assistant)
    }
}

/// How many sub-threads work below each thread, at any depth; those without any are left out.
pub fn works_below(threads: &[Thread]) -> HashMap<&ThreadId, usize> {
    let mut out = HashMap::new();
    let mut working = threads
        .iter()
        .filter(|t| t.status == ThreadStatus::Working && is_worker(t))
        .peekable();
    if working.peek().is_none() {
        return out;
    }
    let by: HashMap<&ThreadId, &Thread> = threads.iter().map(|t| (&t.id, t)).collect();
    for t in working {
        let mut seen = HashSet::from([&t.id]);
        let mut at = t;
        while let Some(up) = at.parent_id.as_ref().filter(|_| is_worker(at))
            && seen.insert(up)
        {
            *out.entry(up).or_default() += 1;
            let Some(up) = by.get(up) else { break };
            at = up;
        }
    }
    out
}

/// How a sub-thread differs from the thread above it.
pub fn apart(
    t: &Thread,
    above: &Thread,
    projects: &[Project],
    agent: impl Fn(Provider) -> String,
) -> Vec<String> {
    let mut out = Vec::new();
    if t.provider != above.provider {
        out.push(agent(t.provider));
    }
    if matches!(t.workspace, Workspace::Worktree { .. }) && t.workspace != above.workspace {
        out.push("own worktree".to_owned());
    }
    if t.project_id != above.project_id {
        let its = projects.iter().find(|p| p.id == t.project_id);
        out.extend(its.map(|p| p.name.clone()));
    }
    if t.origin == Some(ThreadOrigin::Spawn) {
        out.push("started by you".to_owned());
    }
    out
}

/// How the latest turn of a sub-thread stands.
#[derive(Debug, Clone, Default)]
pub struct Turn {
    pub began: Option<i64>,
    pub ended: Option<i64>,
    /// Why it did not end well.
    pub error: Option<String>,
    /// How it ended is known: without an `error`, well.
    pub known: bool,
    /// What it does now, or its reply.
    pub line: String,
}

/// The row of a sub-thread. `below`: how many under it need the user, and how many work.
pub fn sub_thread(
    t: &Thread,
    title: String,
    apart: Vec<String>,
    turn: Turn,
    below: (usize, usize),
) -> Worker {
    let waits = |n: usize| match n {
        1 => "Waits for its sub-thread".to_owned(),
        _ => "Waits for its sub-threads".to_owned(),
    };
    let (state, line) = match (t.status, below, turn.error) {
        (ThreadStatus::NeedsYou, ..) => (State::NeedsYou, turn.line),
        (_, (asks @ 1.., _), _) => (State::Below, waits(asks)),
        (ThreadStatus::Working, ..) => (State::Working, turn.line),
        (_, (_, works @ 1..), _) => (State::Working, waits(works)),
        (.., Some(why)) if why == "interrupted" => (State::Stopped, "Stopped".to_owned()),
        (.., Some(why)) => (State::Failed, one_line(&crate::words::error_text(&why))),
        _ if !turn.known => (State::Ended, turn.line),
        _ => (State::Done, turn.line),
    };
    Worker {
        of: Of::Thread(t.id.clone()),
        under: t.parent_id.clone().unwrap_or(t.id.clone()),
        title,
        state,
        start: t.created_at,
        began: turn.began,
        ended: turn.ended,
        apart,
        line,
    }
}

/// Whether a call hands work to a sub-agent of the harness.
pub fn is_helper(tool: &str) -> bool {
    ["task", "agent", "subagent"]
        .iter()
        .any(|t| tool.eq_ignore_ascii_case(t))
}

/// Whether a step waits for another thread: then its chat does nothing itself.
pub fn is_wait(tool: &str) -> bool {
    own_tool(tool) == Some("wait_thread")
}

/// The call of a helper, as both apps know it.
pub struct Call<'a> {
    pub id: &'a str,
    pub summary: &'a str,
    pub input_json: &'a str,
    pub output: &'a str,
    /// `None` while it runs.
    pub ok: Option<bool>,
    pub began: i64,
    pub ended: Option<i64>,
    /// What it did last (`helpers::Known::now`), `None` if its harness does not tell.
    pub now: Option<&'a HelperNow>,
}

/// The output of a helper's call that somebody stopped.
pub const INTERRUPTED: &str = "interrupted";

/// The row of a helper. `open`: the turn it is in still goes on. A helper can work on after that:
/// the server ends the call of one whose steps it knows once it is gone. Of others nothing is told.
pub fn helper(under: &ThreadId, call: Call, open: bool) -> Worker {
    let v: Value = serde_json::from_str(call.input_json).unwrap_or(Value::Null);
    let title = field(&v, &["description", "title"])
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .or(Some(call.summary).filter(|s| !s.is_empty()))
        .map(str::to_owned)
        .or_else(|| field(&v, &["prompt"]).map(one_line))
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| Kind::Helper.word().to_owned());
    let result = one_line(call.output);
    let (state, line) = match call.ok {
        None if open || call.now.is_some() => {
            let line = call.now.map(|n| n.line.clone());
            (State::Working, line.unwrap_or_default())
        }
        None => (State::Stopped, "Stopped".to_owned()),
        Some(false) if result == INTERRUPTED => (State::Stopped, "Stopped".to_owned()),
        Some(false) if result.is_empty() => (State::Failed, "No reply".to_owned()),
        Some(false) => (State::Failed, result),
        // Its last message is its result, without what the harness writes around that.
        Some(true) => {
            let said = call.now.filter(|n| n.said && !n.line.is_empty());
            (State::Done, said.map_or(result, |n| n.line.clone()))
        }
    };
    Worker {
        of: Of::Helper(call.id.to_owned()),
        under: under.clone(),
        title,
        state,
        start: call.began,
        began: (call.began > 0).then_some(call.began),
        ended: call.ended,
        apart: Vec::new(),
        line,
    }
}

/// The row of a command, which is called `title`.
pub fn command(under: &ThreadId, r: &Run, title: String) -> Worker {
    let (state, line) = match (r.ended_at, r.code) {
        (None, _) => (State::Working, r.last_line.clone()),
        (_, None) => (State::Stopped, "Stopped".to_owned()),
        (_, Some(0)) => (State::Done, r.last_line.clone()),
        (_, Some(code)) => (State::Failed, format!("Exit {code}")),
    };
    Worker {
        of: Of::Command(r.id),
        under: under.clone(),
        title,
        state,
        start: r.started_at,
        began: Some(r.started_at),
        ended: r.ended_at,
        apart: Vec::new(),
        line,
    }
}

/// All that works below a chat, as the Work list shows it.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Work {
    /// Each with how many it sits under.
    pub rows: Vec<(usize, Worker)>,
    /// So many of `rows` are at work, or have something under them that is; the finished follow.
    pub going: usize,
}

impl Work {
    /// Order `all`, which are in no order, below the thread `top`: what works first, by when it
    /// was started, then what is over, the latest first.
    pub fn new(top: &ThreadId, all: Vec<Worker>) -> Self {
        let mut by: HashMap<ThreadId, Vec<Worker>> = HashMap::new();
        for w in all {
            by.entry(w.under.clone()).or_default().push(w);
        }
        let mut parts: Vec<Vec<(usize, Worker)>> = Vec::new();
        for w in by.remove(top).unwrap_or_default() {
            let mut part = Vec::new();
            nest(w, 0, &mut by, &mut part);
            parts.push(part);
        }
        let (mut on, mut over): (Vec<_>, Vec<_>) =
            (parts.into_iter()).partition(|p| p.iter().any(|(_, w)| !w.state.over()));
        on.sort_by_cached_key(|p| p[0].1.place());
        over.sort_by_key(|p| std::cmp::Reverse(p[0].1.ended));
        let going = on.iter().map(Vec::len).sum();
        let rows = on.into_iter().chain(over).flatten().collect();
        Self { rows, going }
    }

    /// How many are in this state.
    pub fn in_state(&self, state: State) -> usize {
        self.rows.iter().filter(|(_, w)| w.state == state).count()
    }

    /// "4 at work · 1 needs you"; empty if all is over.
    pub fn headline(&self) -> String {
        let (works, asks) = (
            self.in_state(State::Working),
            self.in_state(State::NeedsYou),
        );
        let works = (works > 0).then(|| format!("{works} at work"));
        let s = if asks == 1 { "s" } else { "" };
        let asks = (asks > 0).then(|| format!("{asks} need{s} you"));
        let parts: Vec<_> = works.into_iter().chain(asks).collect();
        parts.join(" · ")
    }

    /// What the open working line shows, a line each: all of `rows` that is not over, in that order.
    pub fn lines(&self) -> impl Iterator<Item = (usize, &Worker)> {
        let going = self.rows[..self.going].iter();
        going.filter(|(_, w)| !w.state.over()).map(|(d, w)| (*d, w))
    }

    /// Bring `slots`, which were [`Self::lines`], up to date while the pointer is over them: each
    /// stays where it is, also one that is over, and new ones come after them.
    pub fn hold(&self, slots: &mut Vec<(usize, Worker)>) {
        for (_, w) in slots.iter_mut() {
            match self.rows.iter().find(|(_, now)| now.of == w.of) {
                Some((_, now)) => *w = now.clone(),
                None if !w.state.over() => w.state = State::Ended,
                None => {}
            }
        }
        for (depth, w) in self.lines() {
            if !slots.iter().any(|(_, s)| s.of == w.of) {
                slots.push((depth, w.clone()));
            }
        }
    }

    pub fn working(&self) -> impl Iterator<Item = &Worker> {
        let all = self.rows.iter().map(|(_, w)| w);
        all.filter(|w| w.state == State::Working)
    }
}

/// `w` and what is under it. Each thread's are taken once, so a circle ends.
fn nest(
    w: Worker,
    depth: usize,
    by: &mut HashMap<ThreadId, Vec<Worker>>,
    out: &mut Vec<(usize, Worker)>,
) {
    let mut under = w.thread().and_then(|id| by.remove(id)).unwrap_or_default();
    under.sort_by_cached_key(|w| (w.state.over(), w.place()));
    out.push((depth, w));
    for w in under {
        nest(w, depth + 1, by, out);
    }
}

/// The most rows of a block in the chat that are over and may fold.
const SHOWN: usize = 3;

/// Which rows of a block fold away: all but the newest three of those that `may`.
pub fn folds(may: &[bool]) -> Vec<bool> {
    let mut left = may.iter().filter(|m| **m).count().saturating_sub(SHOWN);
    let fold = |m: &bool| {
        let folds = *m && left > 0;
        left -= usize::from(folds);
        folds
    };
    may.iter().map(fold).collect()
}

/// The most lines of the open working line in sight; the others are scrolled to.
pub const LINES: usize = 6;

/// The chats whose working line the user opened, each with the lines it has room for.
#[derive(Debug, Default)]
pub struct Opened {
    rooms: HashMap<ThreadId, usize>,
    /// The chat on screen: only that one holds room.
    shown: Option<ThreadId>,
}

impl Opened {
    pub fn toggle(&mut self, chat: &ThreadId) {
        if self.rooms.remove(chat).is_none() {
            self.rooms.insert(chat.clone(), 0);
        }
    }

    /// For how many lines there is room now that there are `lines`; `None` if it is not open. The
    /// room of one that is over stays while others work, or the chat above would move. So this
    /// must hear of no lines too, also when the working line is gone with them.
    pub fn room(&mut self, chat: &ThreadId, lines: usize) -> Option<usize> {
        if self.shown.as_ref() != Some(chat) {
            self.leave();
            self.shown = Some(chat.clone());
        }
        let room = self.rooms.get_mut(chat)?;
        *room = match lines {
            0 => 0,
            n => n.min(LINES).max(*room),
        };
        Some(*room)
    }

    /// As [`Self::room`] said last.
    pub fn last_room(&self, chat: &ThreadId) -> Option<usize> {
        self.rooms.get(chat).copied()
    }

    /// The chat is not on screen any more: nothing moves there when its room goes.
    pub fn leave(&mut self) {
        if let Some(room) = self.shown.take().and_then(|id| self.rooms.get_mut(&id)) {
            *room = 0;
        }
    }
}

/// The mark on the left of the working line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mark {
    Works,
    NeedsYou,
    Limit,
    Waits,
}

/// The working line: what a chat does now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub mark: Mark,
    pub lead: String,
    pub what: String,
    /// `what` is a command or a file.
    pub code: bool,
    pub time: Time,
    /// What works below, by kind.
    pub below: Vec<(Kind, usize)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Time {
    Unknown,
    Since(i64),
    Until(i64),
}

impl Line {
    /// "3m 10s", "in 1h 20m".
    pub fn time(&self, now: i64) -> String {
        match self.time {
            Time::Since(at) => goals::time((now - at).max(0)),
            Time::Until(at) if at > now => format!("in {}", goals::minutes(at - now)),
            _ => String::new(),
        }
    }

    /// All in one text: "Running cargo test", "5-hour limit · goes on at 16:00".
    pub fn words(&self) -> String {
        let goes_on = self.code || self.lead == WAITING;
        match self.what.as_str() {
            "" => self.lead.clone(),
            what if goes_on => format!("{} {what}", self.lead),
            what => format!("{} · {what}", self.lead),
        }
    }
}

const WAITING: &str = "Waiting for";

/// What is known of a chat for its working line.
#[derive(Default)]
pub struct Now<'a> {
    pub status: Option<ThreadStatus>,
    /// What it asks first, "Run command?", and since when.
    pub ask: Option<(String, Option<i64>)>,
    pub limit: Option<&'a LimitStop>,
    pub goal: Option<&'a Goal>,
    /// The steps that run now, without the calls of helpers.
    pub step: Option<Described>,
    /// The thread that the agent waits for with `wait_thread`.
    pub waits_for: Option<ThreadId>,
    pub thinks: bool,
    /// It writes its reply.
    pub writes: bool,
    /// When its turn began.
    pub since: Option<i64>,
}

/// "at 16:00", "on Wed 21:00".
pub type At<'a> = &'a dyn Fn(i64) -> String;

/// The working line of the chat `top`; `None` when nothing works. The first that is true wins.
pub fn line(top: &ThreadId, now: Now, work: &Work, at: At) -> Option<Line> {
    let below = |kind: Kind| work.working().filter(move |w| w.kind() == kind);
    let counts = |kinds: &[Kind]| -> Vec<(Kind, usize)> {
        let n = kinds.iter().map(|k| (*k, below(*k).count()));
        n.filter(|(_, n)| *n > 0).collect()
    };
    let line = |mark, lead: &str, what: String, time| Line {
        mark,
        lead: lead.to_owned(),
        what,
        code: false,
        time,
        below: counts(&Kind::ALL),
    };
    let since = |at: Option<i64>| at.map_or(Time::Unknown, Time::Since);
    let status = now.status?;
    if status == ThreadStatus::NeedsYou {
        let (what, asked) = now.ask.unwrap_or_default();
        return Some(line(Mark::NeedsYou, "Needs you", what, since(asked)));
    }
    if let Some(s) = now.limit {
        let (what, until) = limit_ends(s, at);
        let until = until.map_or(Time::Unknown, Time::Until);
        return Some(line(Mark::Limit, &limit_name(s), what, until));
    }
    if status == ThreadStatus::Idle {
        let threads: Vec<_> = below(Kind::SubThread).collect();
        if threads.is_empty() {
            return None;
        }
        let oldest = threads.iter().filter_map(|w| w.began).min();
        let lead = format!("{} at work", Kind::SubThread.count(threads.len()));
        return Some(Line {
            below: counts(&[Kind::Helper, Kind::Command]),
            ..line(Mark::Waits, &lead, String::new(), since(oldest))
        });
    }
    let own = |w: &&Worker| w.under == *top;
    let mut waited: Vec<_> = match now.step.is_none() && !now.thinks && !now.writes {
        true => below(Kind::Helper).filter(own).collect(),
        false => Vec::new(),
    };
    if let Some(id) = &now.waits_for {
        let its = |w: &&Worker| w.thread() == Some(id);
        waited.extend(work.rows.iter().map(|(_, w)| w).find(its));
    }
    let out = if let Some(first) = waited.first() {
        let what = match &waited[..] {
            [one] => one.title.clone(),
            all if all.iter().all(|w| w.kind() == first.kind()) => first.kind().count(all.len()),
            all => format!("{} others", all.len()),
        };
        let oldest = waited.iter().filter_map(|w| w.began).min();
        line(Mark::Waits, WAITING, what, since(oldest))
    } else if let Some(d) = now.step {
        Line {
            code: matches!(d.icon, "terminal" | "file-text" | "file-pen"),
            ..line(Mark::Works, d.verb_run, d.target, since(now.since))
        }
    } else {
        let lead = if now.thinks { "Thinking" } else { "Working" };
        line(Mark::Works, lead, String::new(), since(now.since))
    };
    let round = now.goal.and_then(round);
    Some(match round {
        Some((lead, began)) => Line {
            what: match out.lead.as_str() {
                "Working" => String::new(),
                _ => out.words(),
            },
            lead,
            code: false,
            time: Time::Since(began),
            ..out
        },
        None => out,
    })
}

/// "Round 4 of 25", and when it began, while a goal works.
pub fn round(g: &Goal) -> Option<(String, i64)> {
    let r = g.rounds.last().filter(|r| r.ended_at.is_none())?;
    let words = format!("Round {} of {}", r.number, g.cap.rounds);
    (g.status == GoalStatus::Working).then_some((words, r.started_at))
}

/// "5-hour limit".
pub fn limit_name(s: &LimitStop) -> String {
    match s.name.as_str() {
        "" => "Usage limit".to_owned(),
        name => format!("{name} limit"),
    }
}

/// "goes on at 16:00", or "resets at 16:00" if the user must continue it, and when that is.
pub fn limit_ends(s: &LimitStop, at: At) -> (String, Option<i64>) {
    let goes_on = if s.held { s.resets_at } else { s.resume_at };
    match (goes_on, s.resets_at) {
        (Some(t), _) => {
            let when = at(t);
            // Not "goes on on Wed".
            let when = when.strip_prefix("on ").unwrap_or(&when);
            (format!("goes on {when}"), Some(t))
        }
        (None, Some(t)) => (format!("resets {}", at(t)), Some(t)),
        (None, None) => (String::new(), None),
    }
}

/// "Helper", if a sub-agent of the harness asks and the request says so.
pub fn asker(input_json: &str) -> Option<&'static str> {
    let v: Value = serde_json::from_str(input_json).ok()?;
    (field(&v, &["from"]) == Some("sub-agent")).then(|| Kind::Helper.word())
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{GoalCap, GoalRound, PermissionMode, ProjectId};

    use super::*;

    fn id(s: &str) -> ThreadId {
        ThreadId(s.into())
    }

    fn thread(name: &str, parent: &str, status: ThreadStatus) -> Thread {
        Thread {
            id: id(name),
            project_id: ProjectId("p".into()),
            title: name.into(),
            pinned_at: None,
            unread_at: None,
            created_at: 0,
            updated_at: 0,
            status,
            provider: Provider::ClaudeCode,
            model: None,
            permission_mode: PermissionMode::Default,
            parent_id: (!parent.is_empty()).then(|| id(parent)),
            origin: Some(ThreadOrigin::Agent),
            workspace: Workspace::Main,
            branch: None,
            pr: None,
            agent: None,
            agent_access: None,
            auto_continue: false,
            archived: false,
            settled_at: None,
            effort: None,
            tools: None,
            handoff: None,
        }
    }

    fn settled(name: &str, parent: &str) -> Thread {
        Thread {
            settled_at: Some(1),
            ..thread(name, parent, ThreadStatus::Idle)
        }
    }

    #[test]
    fn a_settled_sub_thread_loads_its_reply_until_more_is_needed() {
        let (reply, page) = (Some(Load::Reply), Some(Load::Page));
        let mut t = settled("a", "top");
        assert_eq!(Load::due(&t, false, None), reply);
        assert_eq!(Load::due(&t, false, reply), None, "asked for once");
        // The user opens it.
        assert_eq!(Load::due(&t, true, reply), page);
        assert_eq!(Load::due(&t, true, None), page);
        assert_eq!(Load::due(&t, true, page), None);
        assert_eq!(Load::due(&t, false, page), None, "what is here stays");
        // It asks, or a new message has it work again: before or after it is unsettled.
        for status in [ThreadStatus::Working, ThreadStatus::NeedsYou] {
            t.status = status;
            assert_eq!(Load::due(&t, false, reply), page);
        }
        t.settled_at = None;
        assert_eq!(Load::due(&t, false, reply), page);
    }

    #[test]
    fn a_sub_thread_that_is_not_settled_loads_its_page() {
        use ThreadStatus::*;
        for status in [Working, NeedsYou, Idle] {
            let t = thread("a", "top", status);
            assert_eq!(Load::due(&t, false, None), Some(Load::Page));
        }
    }

    #[test]
    fn nested_sub_threads_load_each_by_its_own_state() {
        let all = [
            thread("top", "", ThreadStatus::Idle),
            settled("a", "top"),
            thread("a1", "a", ThreadStatus::Working),
            thread("b", "top", ThreadStatus::Working),
            settled("b1", "b"),
        ];
        let its = under(&all[0], &all).into_iter();
        let its: Vec<_> = its.map(|(t, _)| (&*t.id.0, Load::of(t, false))).collect();
        let (reply, page) = (Load::Reply, Load::Page);
        assert_eq!(
            its,
            [("a", reply), ("b", page), ("a1", page), ("b1", reply)]
        );
    }

    #[test]
    fn a_page_without_the_reply_is_not_enough_for_a_card() {
        let says = |role| Timeline {
            messages: vec![bunshn_protocol::Message {
                id: 1,
                thread_id: id("a"),
                role,
                text: "x".into(),
                created_at: 1,
                message_id: None,
            }],
            ..Timeline::default()
        };
        assert!(Load::Reply.is_enough(&says(Role::Assistant)));
        assert!(!Load::Reply.is_enough(&says(Role::System)));
        assert!(!Load::Reply.is_enough(&says(Role::User)));
        // There is no more to ask for.
        assert!(Load::Page.is_enough(&Timeline::default()));
    }

    fn sub(name: &str, parent: &str, status: ThreadStatus, at: i64) -> Worker {
        let mut t = thread(name, parent, status);
        t.created_at = at;
        let turn = Turn {
            began: Some(at),
            ended: (status == ThreadStatus::Idle).then_some(at + 5_000),
            known: true,
            ..Turn::default()
        };
        sub_thread(&t, t.title.clone(), Vec::new(), turn, (0, 0))
    }

    fn helps(name: &str, ok: Option<bool>, output: &str, at: i64) -> Worker {
        let input = format!(r#"{{"description":"{name}","prompt":"x"}}"#);
        let call = Call {
            id: name,
            summary: "",
            input_json: &input,
            output,
            ok,
            began: at,
            ended: ok.map(|_| at + 72_000),
            now: None,
        };
        helper(&id("top"), call, true)
    }

    fn run(id: u64, code: Option<Option<i32>>) -> Run {
        Run {
            id,
            command: "npm run dev".into(),
            started_at: 1_000,
            ended_at: code.map(|_| 61_000),
            code: code.flatten(),
            last_line: "ready".into(),
            action: None,
            setup: false,
        }
    }

    #[test]
    fn the_open_line_has_what_works_or_asks_and_keeps_its_room() {
        use ThreadStatus::{Idle, NeedsYou, Working};
        let mut all = vec![
            sub("later", "top", NeedsYou, 30),
            sub("first", "top", Working, 10),
            sub("over", "top", Idle, 5),
            sub("under first", "first", Working, 20),
            sub("over under first", "first", Idle, 15),
        ];
        let lines = |all: &[Worker]| -> Vec<(usize, String)> {
            let work = Work::new(&id("top"), all.to_vec());
            work.lines().map(|(d, w)| (d, w.title.clone())).collect()
        };
        let row = |depth: usize, title: &str| (depth, title.to_owned());
        let three = [row(0, "first"), row(1, "under first"), row(0, "later")];
        assert_eq!(lines(&all), three);
        all.truncate(1);
        assert_eq!(lines(&all), [row(0, "later")]);

        let mut opened = Opened::default();
        let (a, b) = (id("a"), id("b"));
        assert_eq!(opened.room(&a, 3), None);
        opened.toggle(&a);
        let rooms = [3, 1, 4, 20, 2, 0, 1].map(|n| opened.room(&a, n));
        assert_eq!(rooms, [3, 3, 4, LINES, LINES, 0, 1].map(Some));
        assert_eq!(opened.room(&b, 3), None, "each chat has its own");
        opened.toggle(&a);
        assert_eq!(opened.room(&a, 3), None);
        opened.toggle(&a);
        assert_eq!(opened.room(&a, 2), Some(2), "opened again, it begins anew");
        assert_eq!(opened.room(&a, 1), Some(2));
        opened.room(&b, 0);
        assert_eq!(opened.room(&a, 1), Some(1), "nobody saw it");
    }

    #[test]
    fn held_lines_stay_where_they_are() {
        use ThreadStatus::{Idle, Working};
        let work = |all: Vec<Worker>| Work::new(&id("top"), all);
        let on = |name: &str, at| sub(name, "top", Working, at);
        let first = work(vec![on("a", 1), on("b", 2), on("c", 3)]);
        let mut slots: Vec<_> = first.lines().map(|(d, w)| (d, w.clone())).collect();
        // "a" is over, "b" is gone altogether, and "early" has its place before them all.
        let next = work(vec![sub("a", "top", Idle, 1), on("c", 3), on("early", 0)]);
        next.hold(&mut slots);
        let look = slots.iter().map(|(_, w)| (&*w.title, w.state));
        let is = [
            ("a", State::Done),
            ("b", State::Ended),
            ("c", State::Working),
            ("early", State::Working),
        ];
        assert_eq!(look.collect::<Vec<_>>(), is);
    }

    fn at(_: i64) -> String {
        "at 16:00".to_owned()
    }

    fn titles(work: &Work) -> Vec<String> {
        let row = |(depth, w): &(usize, Worker)| format!("{}{}", "  ".repeat(*depth), w.title);
        work.rows.iter().map(row).collect()
    }

    #[test]
    fn each_kind_says_how_it_stands() {
        let look = |w: &Worker| (w.about(), w.state, w.line.clone(), w.time(200_000));
        let of = |code| look(&command(&id("top"), &run(1, code), "npm run dev".into()));
        let all = |a: &str, s, l: &str, t: &str| (a.to_owned(), s, l.to_owned(), t.to_owned());
        assert_eq!(of(None), all("Command", State::Working, "ready", "3m 19s"));
        let ended = |s, l| all("Command", s, l, "2m");
        assert_eq!(of(Some(Some(0))), ended(State::Done, "ready"));
        assert_eq!(of(Some(Some(2))), ended(State::Failed, "Exit 2"));
        assert_eq!(of(Some(None)), ended(State::Stopped, "Stopped"));

        let found = helps("Check", Some(true), "## 4 crates\nmore", 1);
        let done = all("Helper", State::Done, "4 crates", "2m");
        assert_eq!(found.worked(200_000), "1m 12s");
        assert_eq!((found.title.as_str(), look(&found)), ("Check", done));
        assert_eq!(helps("x", Some(false), "", 1).line, "No reply");
        // No helper outlives its turn.
        let call = Call {
            id: "c",
            summary: "look",
            input_json: "",
            output: "",
            ok: None,
            began: 0,
            ended: None,
            now: None,
        };
        let left = helper(&id("top"), call, false);
        assert_eq!((left.title.as_str(), left.state), ("look", State::Stopped));
        assert_eq!(left.time(9_000), "");
        let names = ["Task", "Agent", "subagent", "TodoWrite", "TaskOutput"];
        assert_eq!(names.map(is_helper), [true, true, true, false, false]);
    }

    #[test]
    fn a_sub_thread_shows_what_is_under_it() {
        let row = |status, below, error: Option<&str>, known| {
            let turn = Turn {
                known,
                error: error.map(str::to_owned),
                line: "Reading a.rs".into(),
                ..Turn::default()
            };
            let t = thread("a", "top", status);
            let w = sub_thread(&t, "a".into(), Vec::new(), turn, below);
            (w.state, w.line)
        };
        let state = |status, below, error| row(status, below, error, true);
        use ThreadStatus::{Idle, NeedsYou, Working};
        let is = |s, l: &str| (s, l.to_owned());
        let does = "Reading a.rs";
        assert_eq!(state(Working, (0, 0), None), is(State::Working, does));
        assert_eq!(state(NeedsYou, (1, 0), None), is(State::NeedsYou, does));
        let waits = "Waits for its sub-thread";
        assert_eq!(state(Working, (1, 1), None), is(State::Below, waits));
        assert_eq!(state(Idle, (0, 1), None), is(State::Working, waits));
        let why = |e| state(Idle, (0, 0), Some(e));
        assert_eq!(why("interrupted"), is(State::Stopped, "Stopped"));
        assert_eq!(
            why("no credit"),
            is(State::Failed, "Turn failed: no credit")
        );
        assert_eq!(state(Idle, (0, 0), None), is(State::Done, does));
        // Nobody said that it went well.
        assert_eq!(row(Idle, (0, 0), None, false), is(State::Ended, does));
        assert!(State::Ended.over());
    }

    #[test]
    fn only_what_differs_is_said() {
        let above = thread("top", "", ThreadStatus::Idle);
        let mut t = thread("a", "top", ThreadStatus::Idle);
        let say = |t: &Thread| apart(t, &above, &[], |p| format!("{p:?}")).join(" · ");
        assert_eq!(say(&t), "");
        t.provider = Provider::Codex;
        t.origin = Some(ThreadOrigin::Spawn);
        t.workspace = Workspace::Worktree {
            path: "w".into(),
            branch: "b".into(),
        };
        assert_eq!(say(&t), "Codex · own worktree · started by you");
        assert!(is_worker(&t) && !is_worker(&above));
        t.origin = Some(ThreadOrigin::Fork);
        assert!(!is_worker(&t) && beside(&t) == Some(("git-fork", "Fork")));
    }

    #[test]
    fn the_work_list_has_what_works_first_and_nests() {
        use ThreadStatus::{Idle, Working};
        let all = vec![
            sub("old", "top", Idle, 1),
            helps("found", Some(true), "x", 2),
            helps("looks", None, "", 60),
            sub("deep", "build", Working, 40),
            // Its own turn is over, but one under it works.
            sub("build", "top", Idle, 30),
            sub("lost", "elsewhere", Working, 1),
        ];
        let work = Work::new(&id("top"), all);
        assert_eq!(titles(&work), ["build", "  deep", "looks", "found", "old"]);
        assert_eq!((work.going, &*work.headline()), (3, "2 at work"));
        // A circle ends.
        let round = vec![sub("a", "b", Working, 1), sub("b", "a", Working, 1)];
        assert_eq!(titles(&Work::new(&id("a"), round)), ["b", "  a"]);
    }

    #[test]
    fn a_line_keeps_its_place_when_its_worker_asks_or_begins_a_turn() {
        use ThreadStatus::{NeedsYou, Working};
        let mut all = vec![
            sub("a", "top", Working, 10),
            sub("b", "top", Working, 20),
            sub("a1", "a", Working, 30),
            sub("a2", "a", Working, 40),
        ];
        let order = ["a", "  a1", "  a2", "b"];
        assert_eq!(titles(&Work::new(&id("top"), all.clone())), order);
        for (i, name, under) in [(0, "a", "top"), (2, "a1", "a")] {
            let mut asks = sub(name, under, NeedsYou, all[i].began.unwrap());
            asks.began = Some(500);
            all[i] = asks;
        }
        assert_eq!(titles(&Work::new(&id("top"), all.clone())), order);
        // Two that began together do not swap when the app hears of them in another order.
        let two = |names: [&str; 2]| names.map(|n| sub(n, "top", Working, 7)).to_vec();
        let [one, other] = [["x", "y"], ["y", "x"]].map(|n| titles(&Work::new(&id("top"), two(n))));
        assert_eq!(one, other);
    }

    #[test]
    fn who_works_below_is_counted_at_any_depth() {
        use ThreadStatus::{Idle, Working};
        let mut fork = thread("fork", "top", Working);
        fork.origin = Some(ThreadOrigin::Fork);
        let all = [
            thread("top", "", Idle),
            thread("build", "top", Idle),
            thread("deep", "build", Working),
            fork,
            thread("own", "fork", Working),
            // A circle ends.
            thread("x", "y", Working),
            thread("y", "x", Idle),
        ];
        let works = works_below(&all);
        let count = |name| works.get(&id(name)).copied().unwrap_or(0);
        assert_eq!(["top", "build", "deep", "fork"].map(count), [1, 1, 0, 1]);
        let below = |top: usize| -> Vec<(&str, &str)> {
            let its = under(&all[top], &all).into_iter();
            its.map(|(t, up)| (&*t.id.0, &*up.id.0)).collect()
        };
        assert_eq!(below(0), [("build", "top"), ("deep", "build")]);
        assert_eq!(below(5), [("y", "x")]);
    }

    #[test]
    fn older_rows_that_are_done_fold() {
        assert_eq!(folds(&[true; 3]), [false; 3]);
        let may = [true, false, true, true, true, true];
        assert_eq!(folds(&may), [true, false, true, false, false, false]);
    }

    fn does(verb_run: &'static str, target: &str) -> Option<Described> {
        Some(Described {
            icon: "terminal",
            verb: "Ran",
            verb_run,
            target: target.into(),
            scope: None,
            added: 0,
            removed: 0,
        })
    }

    #[test]
    fn the_first_that_is_true_is_on_the_line() {
        use ThreadStatus::{Idle, NeedsYou, Working};
        let top = id("top");
        let none = Work::default();
        let one = Work::new(&top, vec![helps("Find files", None, "", 3_000)]);
        let now = |status| Now {
            status: Some(status),
            since: Some(1_000),
            ..Now::default()
        };
        let say = |n: Now, w: &Work| {
            let l = line(&top, n, w, &at)?;
            Some((l.mark, l.words(), l.time(63_000)))
        };
        let is = |m, w: &str, t: &str| Some((m, w.to_owned(), t.to_owned()));
        assert_eq!(say(now(Idle), &none), None);
        let works = is(Mark::Works, "Working", "1m 02s");
        assert_eq!(say(now(Working), &none), works);
        let thinks = Now {
            thinks: true,
            ..now(Working)
        };
        assert_eq!(say(thinks, &one), is(Mark::Works, "Thinking", "1m 02s"));
        let runs = || Now {
            step: does("Running", "cargo test"),
            ..now(Working)
        };
        let test = is(Mark::Works, "Running cargo test", "1m 02s");
        assert_eq!(say(runs(), &one), test);
        let l = line(&top, runs(), &one, &at).unwrap();
        assert_eq!((l.code, l.below), (true, vec![(Kind::Helper, 1)]));
        // Nothing but a helper goes on: the chat waits for it.
        let waits = is(Mark::Waits, "Waiting for Find files", "1m 00s");
        assert_eq!(say(now(Working), &one), waits);
        let two = vec![helps("a", None, "", 9_000), helps("b", None, "", 3_000)];
        let two = Work::new(&top, two);
        let waits = is(Mark::Waits, "Waiting for 2 helpers", "1m 00s");
        assert_eq!(say(now(Working), &two), waits);

        // Its limit comes before that, and what it asks before all.
        let stop = LimitStop {
            thread_id: top.clone(),
            name: "5-hour".into(),
            resets_at: Some(63_000 + 80 * 60_000),
            resume_at: None,
            held: false,
            tries: 0,
        };
        let limited = |status| Now {
            limit: Some(&stop),
            ..now(status)
        };
        let resets = is(Mark::Limit, "5-hour limit · resets at 16:00", "in 1h 20m");
        assert_eq!(say(limited(Idle), &one), resets);
        let asks = Now {
            ask: Some(("Run command?".into(), Some(23_000))),
            ..limited(NeedsYou)
        };
        let needs = is(Mark::NeedsYou, "Needs you · Run command?", "40s");
        assert_eq!(say(asks, &one), needs);
        let held = LimitStop {
            held: true,
            ..stop.clone()
        };
        assert_eq!(limit_ends(&held, &at).0, "goes on at 16:00");
    }

    #[test]
    fn sub_threads_keep_the_line_and_a_goal_leads_it() {
        use ThreadStatus::{Idle, Working};
        let top = id("top");
        let command = command(&top, &run(1, None), "npm".into());
        let now = |status| Now {
            status: Some(status),
            ..Now::default()
        };
        // A server that runs all day is no work of the chat.
        let alone = Work::new(&top, vec![command.clone()]);
        assert_eq!(line(&top, now(Idle), &alone, &at), None);
        let kids = vec![
            sub("a", "top", Working, 9_000),
            sub("b", "a", Working, 3_000),
            command,
        ];
        let work = Work::new(&top, kids);
        let l = line(&top, now(Idle), &work, &at).unwrap();
        assert_eq!(l.words(), "2 sub-threads at work");
        assert_eq!(
            (l.time(8_000), l.below),
            ("5s".into(), vec![(Kind::Command, 1)])
        );

        // The one that `wait_thread` names.
        let waits = Now {
            waits_for: Some(id("a")),
            ..now(Working)
        };
        let l = line(&top, waits, &work, &at).unwrap();
        assert_eq!((l.mark, &*l.words()), (Mark::Waits, "Waiting for a"));

        let round = |number, ended_at| GoalRound {
            number,
            started_at: 2_000,
            ended_at,
            tokens: 0,
            reason: String::new(),
        };
        let mut goal = Goal {
            thread_id: top.clone(),
            text: String::new(),
            status: GoalStatus::Working,
            cap: GoalCap::default(),
            rounds: vec![round(3, Some(1)), round(4, None)],
            cents: 0,
            tokens: 0,
        };
        let say = |goal: &Goal, step| {
            let n = Now {
                goal: Some(goal),
                step,
                ..now(Working)
            };
            line(&top, n, &Work::default(), &at).unwrap()
        };
        let l = say(&goal, does("Running", "cargo test"));
        assert_eq!(l.words(), "Round 4 of 25 · Running cargo test");
        assert_eq!(l.time(3_000), "1s");
        assert_eq!(say(&goal, None).words(), "Round 4 of 25");
        goal.status = GoalStatus::Paused;
        assert_eq!(say(&goal, None).words(), "Working");
    }

    #[test]
    fn a_helper_says_what_it_does_and_then_its_last_message() {
        let row = |ok, output, now: &str, open| {
            // The steps here are "Reading" and "Running".
            let n = HelperNow {
                call_id: "h".into(),
                line: now.into(),
                said: !now.starts_with('R'),
                rev: 1,
            };
            let now = (!now.is_empty()).then_some(&n);
            let call = Call {
                id: "h",
                summary: "look",
                input_json: "",
                output,
                ok,
                began: 1,
                ended: None,
                now,
            };
            let w = helper(&id("top"), call, open);
            (w.state, w.line)
        };
        let is = |state, line: &str| (state, line.to_owned());
        let doing = row(None, "", "Reading a.txt", true);
        assert_eq!(doing, is(State::Working, "Reading a.txt"));
        // Its harness tells nothing of it.
        assert_eq!(row(None, "", "", true), is(State::Working, ""));
        assert_eq!(row(Some(true), "found", "", true), is(State::Done, "found"));
        let done = row(Some(true), "<frame> found", "found", true);
        assert_eq!(done, is(State::Done, "found"));
        let stopped = is(State::Stopped, "Stopped");
        assert_eq!(row(Some(false), INTERRUPTED, "Reading", true), stopped);
        assert_eq!(row(None, "", "", false), stopped);
        // It works on after the turn, and a step it left is not its result.
        let doing = row(None, "", "Reading a.txt", false);
        assert_eq!(doing, is(State::Working, "Reading a.txt"));
        let done = row(Some(true), "found", "Running npm run dev", false);
        assert_eq!(done, is(State::Done, "found"));
        let failed = row(Some(false), "no such agent", "Reading", true);
        assert_eq!(failed, is(State::Failed, "no such agent"));
    }

    #[test]
    fn a_request_may_say_that_a_helper_asks() {
        assert_eq!(asker(r#"{"from":"sub-agent"}"#), Some("Helper"));
        assert_eq!(asker(r#"{"from":"a@b"}"#), None);
        assert_eq!(asker("x"), None);
    }
}
