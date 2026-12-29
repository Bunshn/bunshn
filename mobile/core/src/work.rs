//! What works below the open chat (`bunshn_client::workers`): its rows in the chat, the working
//! line above the message box, and the Work list.

use bunshn_client::asks::asked_at;
use bunshn_client::goals;
use bunshn_client::words::{describe, field, one_line, permit};
use bunshn_client::workers::{
    self as shared, Call, Kind, Mark, Now, Of, State as Stands, Turn, Work,
};
use bunshn_protocol::{Approval, Goal, LimitStop, MessageTo, Thread, ThreadId, ThreadStatus};

use crate::chat::Ask;
use crate::log::{Log, Row, Step};
use crate::model::State;
use crate::reports::Doc;
use crate::{Core, Inner, lock, now_ms};

/// The most characters of what a worker does or said.
const LINE: usize = 200;
/// The rows of the Work list that are over; the others are in the chat.
const FINISHED: usize = 30;

/// Named by what the user can do with it.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum WorkerKind {
    SubThread,
    /// A harness's own sub-agent.
    Helper,
    Command,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum WorkerState {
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

/// One that works below a chat, or did.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Worker {
    /// Tells it from all others.
    pub key: String,
    pub kind: WorkerKind,
    /// What it opens: a thread, a step (`Core::step`), or the number of a command.
    pub id: String,
    /// The thread it works for.
    pub under: String,
    pub title: String,
    /// "Sub-thread · Codex".
    pub about: String,
    /// What it does now, its result or why it failed; "" if nothing is known.
    pub line: String,
    pub state: WorkerState,
    /// "3m 05s", "" if not known.
    pub time: String,
    /// Its time goes on from here: `time_since`.
    pub since: Option<i64>,
    /// It is over since then, or has asked: `ago` says it instead.
    pub ago: Option<i64>,
    /// It has said something that the user has not looked at.
    pub unread: bool,
    /// The question its finished reply ends with, to be shown whole. In the chat only, as all below.
    pub question: String,
    /// What it showed last.
    pub doc: Option<Doc>,
    pub ask: Option<Ask>,
    /// The thread further down that has waited longest for the user: `Core::show_ask` opens what
    /// it asks. "" if there is none.
    pub below: String,
    /// How many of those ask.
    pub asking: u32,
    /// It is over, and behind newer ones.
    pub folds: bool,
    /// A helper with steps to read: `Core::open_helper`. Else `id` is for `Core::step`.
    pub opens: bool,
}

/// All that works below the open chat.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Default)]
pub struct WorkList {
    /// "4 at work · 1 needs you", "" if all is over.
    pub headline: String,
    pub rows: Vec<WorkRow>,
    /// So many of `rows` are at work, or have something under them that is; the finished follow.
    pub going: u32,
    /// Finished ones that are left out.
    pub more: u32,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WorkRow {
    /// How many it sits under.
    pub depth: u32,
    pub worker: Worker,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum LineMark {
    Works,
    NeedsYou,
    Limit,
    Waits,
}

/// What the open chat does now.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WorkingLine {
    pub mark: LineMark,
    /// "Running", "Waiting for", "Round 4 of 25".
    pub lead: String,
    pub what: String,
    /// `what` is a command or a file.
    pub code: bool,
    /// What of all that runs the user allowed, "" if nothing.
    pub allowed: String,
    /// "3m 10s", "in 1h 20m".
    pub time: String,
    pub below: Vec<WorkCount>,
    /// `Core::fold_work` shows what works below, a line each, or hides it.
    pub folds: bool,
    /// For how many of `rows` there is room; `None` if they are hidden.
    pub room: Option<u32>,
    pub rows: Vec<WorkRow>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct WorkCount {
    pub kind: WorkerKind,
    /// "1 sub-thread".
    pub text: String,
}

impl From<Kind> for WorkerKind {
    fn from(kind: Kind) -> Self {
        match kind {
            Kind::SubThread => Self::SubThread,
            Kind::Helper => Self::Helper,
            Kind::Command => Self::Command,
        }
    }
}

impl From<Stands> for WorkerState {
    fn from(state: Stands) -> Self {
        match state {
            Stands::Working => Self::Working,
            Stands::NeedsYou => Self::NeedsYou,
            Stands::Below => Self::Below,
            Stands::Done => Self::Done,
            Stands::Failed => Self::Failed,
            Stands::Stopped => Self::Stopped,
            Stands::Ended => Self::Ended,
        }
    }
}

fn cut(text: &str) -> String {
    text.trim().chars().take(LINE).collect()
}

impl From<shared::Worker> for Worker {
    fn from(w: shared::Worker) -> Self {
        let (key, id) = match &w.of {
            Of::Thread(id) => (format!("thread {}", id.0), id.0.clone()),
            Of::Helper(call) => (format!("helper {call}"), call.clone()),
            Of::Command(run) => (format!("command {run}"), run.to_string()),
        };
        Worker {
            key,
            kind: w.kind().into(),
            id,
            about: w.about(),
            line: cut(&w.line),
            state: w.state.into(),
            time: w.time(now_ms()),
            since: w.began.filter(|_| !w.state.over()),
            ago: w.ended.filter(|_| w.state.over()),
            unread: false,
            doc: None,
            title: cut(&w.title),
            under: w.under.0,
            question: String::new(),
            ask: None,
            below: String::new(),
            asking: 0,
            folds: false,
            opens: false,
        }
    }
}

/// The helpers in what is loaded of a chat.
fn helpers<'a>(
    state: &'a State,
    t: &'a Thread,
    log: &'a Log,
) -> impl Iterator<Item = shared::Worker> + 'a {
    let open = t.status != ThreadStatus::Idle;
    let latest = log.latest();
    let all = log.rows.iter().enumerate();
    all.filter_map(move |(i, row)| match row {
        Row::Step(s) if shared::is_helper(&s.name) && !log.asks_for(s) => {
            Some(state.helper_worker(&t.id, s, open && i >= latest))
        }
        _ => None,
    })
}

/// "Run command?", or the question.
fn title(a: &Approval) -> String {
    match a.questions.first() {
        Some(q) => one_line(&q.question),
        None => {
            permit(
                &a.tool_name,
                &a.input_summary,
                &a.input_json,
                &str::to_owned,
            )
            .title
        }
    }
}

impl State {
    /// A helper by its call; `open`: the turn it is in still goes on.
    pub fn helper_worker(&self, under: &ThreadId, s: &Step, open: bool) -> shared::Worker {
        let call = Call {
            id: &s.call_id,
            summary: &s.summary,
            input_json: &s.input,
            output: &s.output,
            ok: s.ok,
            began: s.started_at,
            ended: s.finished_at,
            now: self.helpers.known.now(under, &s.call_id),
        };
        shared::helper(under, call, open)
    }

    /// The row of the sub-thread `t` of `up`, below which so many work.
    pub fn sub_thread(&self, t: &Thread, up: &Thread, works: usize) -> shared::Worker {
        let log = self.logs.get(&t.id);
        let working = t.status != ThreadStatus::Idle;
        let last = log.and_then(|log| log.turns.last());
        // A turn that does not match the thread's state is about to be asked for again.
        let last = last.filter(|l| l.finished_at.is_none() == working && l.started_at > 0);
        let mut turn = Turn {
            began: match last {
                Some(l) => Some(l.started_at),
                // Of a chat that is not loaded.
                None => (working && log.is_none()).then_some(t.updated_at),
            },
            ended: last.and_then(|l| l.finished_at),
            ..Turn::default()
        };
        if t.status == ThreadStatus::NeedsYou {
            let own = log.and_then(|log| log.asks.first());
            if let Some(a) = own.or_else(|| self.first_ask(&t.id)) {
                turn.began = asked_at(&a.approval_id).or(turn.began);
                turn.line = crate::strip::what(Ask::new(a, &self.place(&t.id)));
            }
        } else if let Some(log) = log {
            turn.error = log.failed.clone().filter(|_| !working);
            // Its page alone does not say how it ended, and a kept one may be older than that.
            turn.known = log.current && !log.turns.is_empty();
            let (line, question) = log.outcome(working);
            turn.line = if line.is_empty() { question } else { line };
        }
        let apart = shared::apart(t, up, &self.projects, |p| p.agent().to_owned());
        let below = (self.below(&t.id).1 as usize, works);
        shared::sub_thread(t, t.title.clone(), apart, turn, below)
    }

    /// With what is known of its thread.
    pub fn worker(&self, w: shared::Worker) -> Worker {
        let its = w.thread().and_then(|id| self.thread(id));
        let unread = its.is_some_and(|t| t.unread_at.is_some());
        let opens = matches!(&w.of, Of::Helper(call) if self.helpers.opens(&w.under, call));
        Worker {
            unread,
            opens,
            ..w.into()
        }
    }

    /// The row of a command of the open thread, if it is known here. `on`: the computer is there.
    fn command(&self, thread: &ThreadId, run: u64, on: bool) -> Option<shared::Worker> {
        let run = self.commands.of(thread).iter().find(|r| r.id == run)?;
        let title = crate::runs::title(&run.command, self.place(thread).root());
        let mut w = shared::command(thread, run, title);
        if !on && w.state == Stands::Working {
            (w.state, w.line) = (Stands::Stopped, "Was running".to_owned());
        }
        Some(w)
    }

    /// The worker that a step of the open chat began, or of a helper `under` that thread; `open`:
    /// its turn goes on.
    pub fn step_worker(
        &self,
        under: Option<&ThreadId>,
        s: &Step,
        log: &Log,
        open: bool,
        on: bool,
    ) -> Option<Worker> {
        let id = match under {
            Some(id) => id,
            None => &self.open_thread()?.id,
        };
        // One that waits for a yes has not begun.
        if shared::is_helper(&s.name) && !log.asks_for(s) {
            return Some(self.worker(self.helper_worker(id, s, open)));
        }
        let run = s.lead.as_ref()?.started()?;
        Some(self.command(id, run, on)?.into())
    }

    /// The row of a sub-thread in the chat, with what it asks.
    pub fn kid_worker(&self, id: &ThreadId) -> Option<Worker> {
        let t = self.thread(id)?;
        let up = self.thread(t.parent_id.as_ref()?)?;
        let works = shared::works_below(&self.threads).get(id).copied();
        let mut w = self.worker(self.sub_thread(t, up, works.unwrap_or(0)));
        let working = t.status == ThreadStatus::Working;
        let mut docs = self.docs(id).into_iter();
        w.doc = docs.find(|d| d.written || !working);
        w.ask = self.kid_ask(t);
        (w.below, w.asking) = self.below(id);
        if let Some(log) = self.logs.get(id).filter(|log| log.failed.is_none())
            && t.status == ThreadStatus::Idle
        {
            w.question = log.outcome(false).1;
        }
        if w.ask.as_ref().is_some_and(|a| !a.questions.is_empty()) {
            w.line = self.said_with_questions(t);
            w.ago = self.asked_when(t);
            w.since = w.since.filter(|_| w.ago.is_none());
        } else if w.ask.is_some() {
            w.line = "needs you".to_owned();
        } else if w.question.starts_with(&w.line) {
            // It is whole below.
            w.line.clear();
        }
        Some(w)
    }

    /// What a sub-thread asks, to be answered in the chat above it.
    pub fn kid_ask(&self, t: &Thread) -> Option<Ask> {
        let log = self.logs.get(&t.id)?;
        let ask = log.asks.first()?;
        (t.status == ThreadStatus::NeedsYou).then(|| self.ask_in(ask, log))
    }

    /// All that works below the open chat.
    fn work(&self, on: bool) -> Work {
        let Some(top) = self.open_thread() else {
            return Work::default();
        };
        let works = shared::works_below(&self.threads);
        let mut all = Vec::new();
        for (t, up) in shared::under(top, &self.threads) {
            all.push(self.sub_thread(t, up, works.get(&t.id).copied().unwrap_or(0)));
            let logs = self.logs.get(&t.id).into_iter();
            all.extend(logs.flat_map(|l| helpers(self, t, l)));
        }
        all.extend(self.log().into_iter().flat_map(|l| helpers(self, top, l)));
        let runs = self.commands.of(&top.id).iter();
        all.extend(runs.filter_map(|r| self.command(&top.id, r.id, on)));
        Work::new(&top.id, all)
    }

    /// The working line of the open chat. `starting`: its first message is on its way.
    fn line_now(&self, on: bool, starting: bool, at: shared::At) -> Option<(WorkingLine, Work)> {
        let none = ThreadId(String::new());
        let top = self.open_thread();
        let status = match top {
            Some(t) => t.status,
            None if starting => ThreadStatus::Working,
            None => return None,
        };
        let nothing = Log::default();
        let log = self.log().unwrap_or(&nothing);
        let id = top.map_or(&none, |t| &t.id);
        let work = self.work(on);
        let running = |s: &&Step| s.ok.is_none() && !shared::is_helper(&s.name);
        let steps = log.rows[log.latest()..].iter().rev();
        let steps: Vec<&Step> = steps.filter_map(crate::log::step).filter(running).collect();
        let waits_for = steps.iter().find(|s| shared::is_wait(&s.name));
        let waits_for = waits_for.and_then(|s| {
            let v = serde_json::from_str(&s.input).ok()?;
            let id = ThreadId(field(&v, &["thread_id"])?.to_owned());
            let known = work.rows.iter().any(|(_, w)| w.thread() == Some(&id));
            known.then_some(id)
        });
        let place = self.place(id);
        let step = steps.first().filter(|_| waits_for.is_none()).map(|s| {
            describe(&s.name, &s.summary, &s.input, place.root(), &|id| {
                place.label(id)
            })
        });
        let now = Now {
            status: Some(status),
            ask: log
                .asks
                .first()
                .map(|a| (title(a), asked_at(&a.approval_id))),
            limit: self.limits.get(id).filter(|_| on),
            goal: self.goals.get(id),
            step,
            waits_for,
            thinks: log.thinks(),
            writes: log.live.is_some(),
            since: Some(log.since).filter(|at| *at > 0),
        };
        let l = shared::line(id, now, &work, at)?;
        let line = WorkingLine {
            mark: match l.mark {
                Mark::Works => LineMark::Works,
                Mark::NeedsYou => LineMark::NeedsYou,
                Mark::Limit => LineMark::Limit,
                Mark::Waits => LineMark::Waits,
            },
            time: l.time(now_ms()),
            what: cut(&l.what),
            lead: l.lead,
            allowed: String::new(),
            code: l.code,
            below: (l.below.into_iter())
                .map(|(kind, n)| WorkCount {
                    kind: kind.into(),
                    text: kind.count(n),
                })
                .collect(),
            folds: work.lines().next().is_some(),
            room: None,
            rows: Vec::new(),
        };
        Some((line, work))
    }

    /// A thread has this goal, or none any more. Only what its line says is kept.
    pub fn goal_is(&mut self, id: &ThreadId, goal: Option<Goal>) {
        let known = self.thread(id).is_some();
        match goal.filter(|_| known) {
            Some(mut g) => {
                g.text = String::new();
                g.rounds.drain(..g.rounds.len().saturating_sub(1));
                g.rounds.iter_mut().for_each(|r| r.reason = String::new());
                g.rounds.shrink_to_fit();
                self.goals.insert(id.clone(), g);
            }
            None => drop(self.goals.remove(id)),
        }
    }

    /// A usage limit stops a thread, or none does any more.
    pub fn limit_is(&mut self, id: &ThreadId, stop: Option<LimitStop>) {
        let known = self.thread(id).is_some();
        match stop.filter(|_| known) {
            Some(mut s) => {
                s.name = crate::watch::start(&s.name, 60);
                self.limits.insert(id.clone(), s);
            }
            None => drop(self.limits.remove(id)),
        }
    }
}

impl Log {
    /// Whether a step waits for the user's yes.
    pub fn asks_for(&self, s: &Step) -> bool {
        let its = |a: &Approval| a.call_id.as_ref() == Some(&s.call_id);
        self.asks.iter().any(its)
    }
}

impl Inner {
    /// Whether the first message of the open chat is on its way.
    fn starts(&self) -> bool {
        let to = self.state.open.as_ref();
        !matches!(to, None | Some(MessageTo::Thread(_)))
            && to.is_some_and(|to| self.starting(to).is_some())
    }
}

fn row(depth: usize, worker: Worker) -> WorkRow {
    let depth = depth as u32;
    WorkRow { depth, worker }
}

/// "3m 05s" since then.
#[uniffi::export]
pub fn time_since(at: i64) -> String {
    goals::time((now_ms() - at).max(0))
}

#[uniffi::export]
impl Core {
    /// What the open chat does now, `None` when nothing works. Its time goes on by itself.
    pub fn working_line(&self) -> Option<WorkingLine> {
        let at = |at| crate::automations::at(at, now_ms(), &|at| self.listener.offset(at));
        let mut me = lock(&self.inner);
        let now = me.state.line_now(me.online(), me.starts(), &at);
        let open = me.state.open_thread().map(|t| t.id.clone());
        let lines = now.as_ref().map_or(0, |(_, work)| work.lines().count());
        // Also of none: what is over leaves no room for the next.
        let room = open.and_then(|id| me.work_open.room(&id, lines));
        let (mut line, work) = now?;
        line.allowed = me.allowed_now();
        if let Some(room) = room.filter(|_| line.folds) {
            line.room = Some(room as u32);
            let its = |w: &shared::Worker| me.state.worker(w.clone());
            line.rows = (work.lines()).map(|(d, w)| row(d, its(w))).collect();
        }
        Some(line)
    }

    /// Show what works below the open chat in its working line, or hide it. It stays so for this
    /// chat until the app ends.
    pub fn fold_work(&self) {
        let mut me = lock(&self.inner);
        if let Some(id) = me.state.open_thread().map(|t| t.id.clone()) {
            me.work_open.toggle(&id);
        }
    }

    /// All that works below the open chat, and what did: of that the newest, and so many `more`.
    pub fn work(&self, more: u32) -> WorkList {
        let me = lock(&self.inner);
        let work = me.state.work(me.online());
        let shown = work.rows.len().min(work.going + FINISHED + more as usize);
        WorkList {
            headline: work.headline(),
            going: work.going as u32,
            more: (work.rows.len() - shown) as u32,
            rows: (work.rows.into_iter().take(shown))
                .map(|(depth, w)| row(depth, me.state.worker(w)))
                .collect(),
        }
    }
}
