//! What the agents do, for the widget; and of those last written to from this phone, for the
//! lasting notification.
//!
//! The computer does not say who wrote a message. The phone knows its own ones: each comes back as
//! the event that begins its turn. Any other one that begins a turn (written on another device or by
//! an automation) takes the thread away from this phone; what Bunshn itself says to go on, such as a
//! sub-thread's report, does not.

use std::collections::{HashMap, HashSet};

use bunshn_client::asks::asked_at;
use bunshn_client::words::{Described, describe, field};
use bunshn_client::workers::{self, Kind, Mark, Now, Time, Work, Worker};
use bunshn_protocol::{
    ChildReport, Event, LimitStop, MessageTo, PlanEntry, PlanStatus, Request, Role, STEERED,
    Thread, ThreadId, ThreadOrigin, ThreadStatus, Timeline, split_attachments,
};

use crate::model::State;
use crate::watch::start;
use crate::work::{LineMark, WorkerKind};
use crate::{Core, Inner, Link, lock, now_ms};

/// Messages that are followed until they begin a turn. One taken out of the queue never does.
const OUT: usize = 50;
/// Threads whose tasks are kept.
const PLANS: usize = 200;
/// Threads that the widget names.
const ROWS: usize = 3;
/// Messages of a chat to look through for the one that began its turn.
const PAGE: u32 = 50;
/// Characters of a title and of a task: a notification has room for less.
const TEXT: usize = 200;
/// Running steps that are kept of a thread.
const STEPS: usize = 20;
/// Milliseconds in which the report of the last sub-thread starts the next turn. One that comes
/// later has nothing to do with what was written here.
const REPORT: i64 = 60_000;

/// The thread that leads the notification: the one written to last.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Progress {
    pub computer: String,
    /// "" if the phone knows no other.
    pub computer_name: String,
    pub thread_id: String,
    pub title: String,
    /// "Plan 2 of 5 · Measure each part", "Running cargo test".
    pub text: String,
    /// "1 sub-thread, 1 helper below", "" if nothing is.
    pub below: String,
    /// Which task of how many `text` names; `of` is 0 if it names none.
    pub at: u32,
    pub of: u32,
    /// Since when, in Unix milliseconds, if there is a time to show.
    pub since: Option<i64>,
    /// The computer is away, and was last heard then.
    pub heard: Option<i64>,
}

/// What shows outside the app.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Default)]
pub struct Glance {
    pub lead: Option<Progress>,
    /// How many threads work on something sent from this phone, themselves or through others.
    pub working: u32,
    /// Those of them that do not lead.
    pub others: u32,
    /// How many sub-threads and helpers work below these.
    pub below: u32,
    /// How many threads wait for the user, on all computers.
    pub needs_you: u32,
    /// How many threads work, whoever wrote to them. A sub-thread belongs to the work of another.
    pub at_work: u32,
    /// Some of these: first those that wait for the user, then those at work, the newest first.
    pub rows: Vec<Seen>,
    /// A computer that they are of is away, or all are: since then nothing is known.
    pub heard: Option<i64>,
    /// Some computer has said something since the app was started, and still knows this phone.
    pub known: bool,
    /// Some computer no longer knows this phone: nothing of it may stay on screen.
    pub refused: bool,
}

/// A thread on the widget.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Seen {
    pub computer: String,
    pub thread_id: String,
    pub title: String,
    /// "Plan 3 of 5 · ", before the icon of `kind`.
    pub before: String,
    pub kind: Option<WorkerKind>,
    /// "Asks to run a command", "2 helpers", with the computer if the phone knows more.
    pub text: String,
    pub mark: LineMark,
}

/// A message written on this phone, and the turn that it began.
#[derive(Debug, Clone, PartialEq)]
pub struct Mine {
    thread: ThreadId,
    /// Without its files: the computer moves them.
    text: String,
    /// When it was written.
    at: i64,
    title: String,
    works: bool,
    /// When its turn began, or the latest that followed from it; 0 until it has.
    since: i64,
    /// That turn has ended. What it started may work on.
    over: bool,
    /// Since when nothing of it works, 0 while something does.
    rests: i64,
}

type Task = (u32, u32, String);

/// A step that runs, by its call.
#[derive(Debug)]
struct Doing {
    call: String,
    does: Does,
}

#[derive(Debug)]
enum Does {
    /// Since then.
    Helper(i64),
    WaitsFor(ThreadId),
    Step(Described),
}

/// Of one computer, whether on screen or not.
#[derive(Debug, Default)]
pub struct Live {
    /// Sent from here, and not at work yet.
    out: Vec<(MessageTo, String, i64)>,
    mine: Vec<Mine>,
    /// The computer is asked whether these are still the last written to; until it has said so,
    /// what it repeats of earlier says nothing about them.
    asked: Vec<(ThreadId, i64)>,
    /// See `task`; of all threads, until their turns end.
    plans: HashMap<ThreadId, Task>,
    /// What runs in each turn: the helpers of all threads, the other steps of `mine`.
    steps: HashMap<ThreadId, Vec<Doing>>,
    /// When the computer last said something.
    heard: i64,
}

fn bare(text: &str) -> String {
    split_attachments(text).1.trim().to_owned()
}

/// Bunshn itself has the thread go on, after a report, a limit or a goal's round.
fn goes_on(text: &str) -> bool {
    text.starts_with("[Bunshn] ") || ChildReport::parse(text).is_some()
}

/// The server goes on with it by itself.
fn resumes(s: &LimitStop) -> bool {
    s.held || s.resume_at.is_some()
}

/// A message to `to` may be the first of the thread `t`.
fn makes(to: &MessageTo, t: &Thread) -> bool {
    match to {
        MessageTo::New(project) => t.parent_id.is_none() && t.project_id == *project,
        MessageTo::Child(_) => t.parent_id.is_some() && t.parent_id.as_ref() == to.thread(),
        _ => false,
    }
}

impl Live {
    /// A message goes out.
    pub fn wrote(&mut self, to: &MessageTo, text: &str) {
        if self.out.len() >= OUT {
            self.out.remove(0);
        }
        self.out.push((to.clone(), bare(text), now_ms()));
    }

    /// The computer did not take it.
    pub fn refused(&mut self, to: &MessageTo, text: &str) {
        let text = bare(text);
        if let Some(i) = self.out.iter().rposition(|o| o.0 == *to && o.1 == text) {
            self.out.remove(i);
        }
    }

    /// It made this thread of it.
    pub fn made(&mut self, to: &MessageTo, text: &str, thread: &ThreadId) {
        let text = bare(text);
        if let Some(o) = self.out.iter_mut().rfind(|o| o.0 == *to && o.1 == text) {
            o.0 = MessageTo::Thread(thread.clone());
        }
    }

    /// So many milliseconds pass.
    #[cfg(test)]
    pub fn later(&mut self, ms: i64) {
        self.mine.iter_mut().for_each(|m| m.rests -= ms);
    }

    /// The computer does not know this phone any more: nothing is heard of them.
    pub fn ends(&mut self) {
        self.mine.clear();
    }

    pub fn hears(&mut self) {
        self.heard = now_ms();
    }

    fn find(&mut self, id: &ThreadId) -> Option<&mut Mine> {
        self.mine.iter_mut().find(|m| m.thread == *id)
    }

    /// Note an event that `state` is about to take in.
    pub fn note(&mut self, e: &Event, state: &State) {
        match e {
            Event::PlanUpdated { thread_id, entries } => {
                if self.plans.len() < PLANS || self.plans.contains_key(thread_id) {
                    self.plans.insert(thread_id.clone(), task(entries));
                }
            }
            Event::TurnCompleted { thread_id, .. } => {
                self.plans.remove(thread_id);
                // A helper whose steps are known works on, until its call ends.
                if let Some(steps) = self.steps.get_mut(thread_id) {
                    let known = |call: &str| state.helpers.known.now(thread_id, call).is_some();
                    steps.retain(|s| matches!(s.does, Does::Helper(_)) && known(&s.call));
                    if steps.is_empty() {
                        self.steps.remove(thread_id);
                    }
                }
            }
            Event::ThreadDeleted { thread_id } => {
                self.plans.remove(thread_id);
                self.steps.remove(thread_id);
            }
            Event::ToolCallStarted {
                thread_id,
                call_id,
                name,
                input_summary,
                input_json,
            } => {
                let its = [call_id, name, input_summary, input_json].map(String::as_str);
                self.starts(thread_id, its, now_ms(), state);
            }
            Event::ToolCallFinished {
                thread_id, call_id, ..
            } => {
                if let Some(steps) = self.steps.get_mut(thread_id) {
                    steps.retain(|s| s.call != *call_id);
                    if steps.is_empty() {
                        self.steps.remove(thread_id);
                    }
                }
            }
            _ => {}
        }
        if crate::log::of(e).is_some_and(|id| self.asked.iter().any(|(a, _)| a == id)) {
            return;
        }
        if let Some(id) = crate::log::of(e) {
            // The app may have slept since: what comes this late is no report on it.
            let now = now_ms();
            self.mine.retain(|m| m.thread != *id || !m.late(now));
        }
        match e {
            Event::MessageAppended {
                thread_id,
                role: Role::User,
                text,
                message_id,
            } => {
                let text = bare(text);
                let t = state.thread(thread_id);
                let its = |(to, said, _): &(MessageTo, String, i64)| {
                    *said == text
                        && (*to == MessageTo::Thread(thread_id.clone())
                            || t.is_some_and(|t| makes(to, t)))
                };
                let sent = self.out.iter().position(its).map(|i| self.out.remove(i));
                // It joins a turn, and begins none.
                if message_id.as_deref() == Some(STEERED) {
                    return;
                }
                if sent.is_none() && goes_on(&text) {
                    if let Some(m) = self.find(thread_id) {
                        m.works = t.is_some_and(|t| t.status == ThreadStatus::Working);
                        m.since = if m.works { now_ms() } else { 0 };
                        m.over = false;
                    }
                    return;
                }
                self.mine.retain(|m| m.thread != *thread_id);
                if let Some((_, text, at)) = sent {
                    self.begin(t, text, at, 0, false);
                }
            }
            // One that no message began: another's would have taken the thread away.
            Event::TurnStarted { thread_id, .. } => {
                if let Some(m) = self.find(thread_id).filter(|m| m.over) {
                    (m.over, m.since) = (false, now_ms());
                }
            }
            Event::TurnCompleted { thread_id, .. } => {
                if let Some(m) = self.find(thread_id) {
                    (m.over, m.works) = (true, false);
                }
            }
            Event::ThreadDeleted { thread_id } => {
                self.mine.retain(|m| m.thread != *thread_id);
            }
            Event::ThreadUpdated(t) => {
                if let Some(m) = self.find(&t.id) {
                    m.title = start(&t.title, TEXT);
                    m.works = !m.over && t.status == ThreadStatus::Working;
                    if m.works && m.since == 0 {
                        m.since = t.updated_at.min(now_ms());
                    }
                }
            }
            Event::ProjectRemoved { project_id } => {
                let its = |t: &Thread| t.project_id == *project_id;
                self.mine
                    .retain(|m| !state.thread(&m.thread).is_some_and(its));
            }
            _ => {}
        }
    }

    /// A step began: its call, its name, and what went in.
    fn starts(&mut self, id: &ThreadId, its: [&str; 4], at: i64, state: &State) {
        let [call, name, summary, input] = its;
        let does = if workers::is_helper(name) {
            Does::Helper(at)
        } else if self.find(id).is_none() {
            return;
        } else if workers::is_wait(name)
            && let Ok(v) = serde_json::from_str(input)
            && let Some(id) = field(&v, &["thread_id"])
        {
            Does::WaitsFor(ThreadId(start(id, TEXT)))
        } else {
            let place = state.place(id);
            let mut d = describe(name, summary, input, place.root(), &|id| place.label(id));
            d.target = start(&d.target, TEXT);
            d.scope = None;
            Does::Step(d)
        };
        if self.steps.len() >= PLANS && !self.steps.contains_key(id) {
            return;
        }
        let steps = self.steps.entry(id.clone()).or_default();
        if steps.len() < STEPS && steps.iter().all(|s| s.call != call) {
            let call = call.to_owned();
            steps.push(Doing { call, does });
        }
    }

    fn begin(&mut self, t: Option<&Thread>, text: String, at: i64, since: i64, over: bool) {
        // A side chat only answers a question about its thread.
        let Some(t) = t.filter(|t| t.origin != Some(ThreadOrigin::Side)) else {
            return;
        };
        let works = !over && t.status == ThreadStatus::Working;
        self.mine.push(Mine {
            thread: t.id.clone(),
            text,
            at,
            title: start(&t.title, TEXT),
            works,
            since: if works && since == 0 { now_ms() } else { since },
            over,
            rests: 0,
        });
    }

    /// A whole list took the place of what was missed.
    pub fn listed(&mut self, state: &State) {
        let works = |id: &ThreadId| {
            state
                .thread(id)
                .is_some_and(|t| t.status != ThreadStatus::Idle)
        };
        self.plans.retain(|id, _| works(id));
        // Which of them ended meanwhile is not said.
        self.steps.clear();
        self.mine.retain_mut(|m| {
            let t = state.thread(&m.thread);
            m.over |= t.is_some_and(|t| t.status == ThreadStatus::Idle);
            m.works = !m.over && t.is_some_and(|t| t.status == ThreadStatus::Working);
            t.is_some()
        });
    }

    /// Leave those of which nothing works any more, once a report would have come.
    fn settle(&mut self, state: &State, now: i64) {
        if self.mine.is_empty() {
            return;
        }
        let works = workers::works_below(&state.threads);
        let asked = &self.asked;
        self.mine.retain_mut(|m| {
            if !m.over || asked.iter().any(|(id, _)| *id == m.thread) {
                m.rests = 0;
                return true;
            }
            let late = m.late(now);
            m.rests = match m.goes(state, &works) {
                true => 0,
                false if m.rests > 0 => m.rests,
                false => now,
            };
            !late
        });
    }

    /// Connected again: others may have written meanwhile, and what is repeated may be older than
    /// what is known here. Each of these is to be asked for, and the answer goes to `checked`.
    pub fn unsure(&mut self) -> Vec<(Request, Mine)> {
        let out = self.out.iter().filter_map(|(to, text, at)| match to {
            MessageTo::Thread(id) => Some(Mine {
                thread: id.clone(),
                text: text.clone(),
                at: *at,
                title: String::new(),
                works: false,
                since: 0,
                over: false,
                rests: 0,
            }),
            _ => None,
        });
        let all: Vec<_> = self.mine.iter().cloned().chain(out).collect();
        self.asked = all.iter().map(|m| (m.thread.clone(), m.at)).collect();
        let ask = |m: Mine| {
            let page = Request::GetTimelinePage {
                thread_id: m.thread.clone(),
                before: None,
                limit: PAGE,
            };
            (page, m)
        };
        all.into_iter().map(ask).collect()
    }

    /// The end of the chat of one that was `unsure`; `None` if the computer does not say.
    pub fn checked(&mut self, m: Mine, chat: Option<Timeline>, state: &State) {
        self.asked.retain(|(id, at)| (id, *at) != (&m.thread, m.at));
        let Some(chat) = chat else { return };
        let user = |m: &&bunshn_protocol::Message| {
            m.role == Role::User && m.message_id.as_deref() != Some(STEERED)
        };
        let turn = chat.messages.iter().rev().find(user);
        let mut all = chat.messages.iter().rev().filter(user);
        let last = all.find(|l| !goes_on(&bare(&l.text)));
        if last.is_some_and(|l| bare(&l.text) != m.text) {
            // Another one that was asked for may have been found to be the last.
            self.mine.retain(|x| x.thread != m.thread || x.at != m.at);
            return;
        }
        // It is still in the queue, or its turn is so long that it is not on the page.
        if last.is_none() && m.since == 0 {
            return;
        }
        let since = turn.map_or(m.since, |l| l.created_at.min(now_ms()));
        let its = |o: &(MessageTo, String, i64)| {
            o.0 == MessageTo::Thread(m.thread.clone()) && o.1 == m.text
        };
        self.out.retain(|o| !its(o));
        self.mine.retain(|x| x.thread != m.thread);
        let t = state.thread(&m.thread);
        let over = t.is_none_or(|t| t.status == ThreadStatus::Idle);
        if let Some(plan) = chat.plan.as_deref().filter(|_| !over) {
            self.plans.insert(m.thread.clone(), task(plan));
        }
        self.begin(t, m.text, m.at, since, over);
        self.steps.remove(&m.thread);
        for c in chat.tool_calls.iter().filter(|c| !over && c.ok.is_none()) {
            let its = [&c.call_id, &c.name, &c.input_summary, &c.input_json];
            self.starts(&m.thread, its.map(String::as_str), c.started_at, state);
        }
    }

    /// The helpers that a thread waits for or has beside it. One that waits for a yes has not begun.
    fn helpers<'a>(&'a self, id: &'a ThreadId, state: &'a State) -> impl Iterator<Item = Worker> {
        let asks = state.asks.get(id).map_or(&[][..], |a| &a.list);
        let steps = self.steps.get(id).into_iter().flatten();
        steps.filter_map(move |s| match s.does {
            Does::Helper(began) if asks.iter().all(|a| a.call_id.as_ref() != Some(&s.call)) => {
                let call = workers::Call {
                    id: &s.call,
                    summary: "",
                    input_json: "",
                    output: "",
                    ok: None,
                    began,
                    ended: None,
                    now: state.helpers.known.now(id, &s.call),
                };
                Some(workers::helper(id, call, true))
            }
            _ => None,
        })
    }

    /// The sub-threads and helpers at work below a thread.
    fn work(&self, top: &Thread, state: &State, works: &HashMap<&ThreadId, usize>) -> Work {
        let mut all: Vec<_> = self.helpers(&top.id, state).collect();
        for (t, up) in workers::under(top, &state.threads) {
            let below = works.get(&t.id).copied().unwrap_or(0);
            // The others are in between.
            all.push(state.sub_thread(t, up, below));
            all.extend(self.helpers(&t.id, state));
        }
        Work::new(&top.id, all)
    }

    /// What the notification says of `m`, whose thread is `t`.
    fn says(&self, m: &Mine, t: &Thread, state: &State, work: &Work, at: workers::At) -> Says {
        let mut out = Says::default();
        // What asks is told first, also from further down.
        let its = |id: &ThreadId| work.rows.iter().any(|(_, w)| w.thread() == Some(id));
        let mut below = state.line(&t.id).into_iter();
        let below = below.find(|(id, _)| its(id));
        let own = t.status == ThreadStatus::NeedsYou;
        if own || below.is_some() {
            let from = below.filter(|_| !own).map_or(t.id.clone(), |(id, _)| id);
            let asked = state.first_ask(&from);
            let what = asked.map(|_| state.asks_for(&from)).unwrap_or_default();
            let name = state.thread(&from).filter(|_| !own);
            out.text = match (name, what.as_str()) {
                (None, "") => "Needs you".to_owned(),
                (None, what) => format!("Needs you · {what}"),
                (Some(t), "") => format!("Needs you · {}", start(&t.title, TEXT)),
                (Some(t), what) => {
                    let title = start(&t.title, TEXT);
                    format!("Needs you · {title} {}", small(what))
                }
            };
            out.since = asked.and_then(|a| asked_at(&a.approval_id));
            out.below = count(work, &[Kind::SubThread, Kind::Helper]);
            return out;
        }
        let steps = self.steps.get(&t.id).into_iter().flatten().rev();
        let waits_for = steps.clone().find_map(|s| match &s.does {
            Does::WaitsFor(id) => Some(id.clone()),
            _ => None,
        });
        let step = steps.clone().find_map(|s| match &s.does {
            Does::Step(d) => Some(d.clone()),
            _ => None,
        });
        let now = Now {
            status: Some(if m.over { ThreadStatus::Idle } else { t.status }),
            limit: state.limits.get(&t.id),
            goal: state.goals.get(&t.id),
            step: step.filter(|_| waits_for.is_none()),
            waits_for,
            since: Some(m.since).filter(|at| *at > 0),
            ..Now::default()
        };
        let Some(line) = workers::line(&t.id, now, work, at) else {
            let kids = Kids::of(&t.id, state);
            let hidden = |t: &Thread| state.off.contains(&t.project_id);
            out.text = match kids
                .limit
                .map(|s| (workers::limit_name(s), workers::limit_ends(s, at).0))
            {
                _ if kids.asks.is_some_and(hidden) => "A sub-thread needs you".to_owned(),
                Some((name, ends)) if ends.is_empty() => format!("Sub-thread: {name}"),
                Some((name, ends)) => format!("Sub-thread: {name} · {ends}"),
                None => "Working".to_owned(),
            };
            return out;
        };
        out.text = start(&line.words(), TEXT);
        out.since = match line.time {
            Time::Since(at) => Some(at),
            _ => None,
        };
        let own = m.over && line.mark == Mark::Waits;
        out.below = count(work, &[Kind::SubThread, Kind::Helper][usize::from(own)..]);
        if let Some((at, of, task)) = self.plans.get(&t.id).filter(|p| p.1 > 0)
            && !m.over
            && line.mark != Mark::Limit
        {
            let plan = format!("Plan {at} of {of}");
            out.text = match task.as_str() {
                "" => plan,
                task => format!("{plan} · {task}"),
            };
            (out.at, out.of) = (*at, *of);
            out.since = Some(m.since).filter(|at| *at > 0);
        }
        out
    }

    /// What the widget says of `t`: only what changes slowly.
    fn row(&self, t: &Thread, state: &State, works: &Works, at: workers::At) -> Row {
        let mut row = Row {
            before: String::new(),
            kind: None,
            text: String::new(),
            mark: LineMark::Works,
        };
        if t.status == ThreadStatus::NeedsYou {
            row.mark = LineMark::NeedsYou;
            row.text = state.asks_for(&t.id);
            if workers::is_worker(t) {
                row.kind = Some(WorkerKind::SubThread);
                row.text = format!("{} · {}", Kind::SubThread.word(), row.text);
            }
            return row;
        }
        if let Some(s) = state.limits.get(&t.id) {
            row.mark = LineMark::Limit;
            row.text = workers::limit_name(s);
            let (ends, _) = workers::limit_ends(s, at);
            if !ends.is_empty() {
                row.text = format!("{} · {ends}", row.text);
            }
            return row;
        }
        if t.status == ThreadStatus::Idle {
            let work = self.work(t, state, works);
            let kids = work.working().filter(|w| w.kind() == Kind::SubThread);
            (row.mark, row.kind) = (LineMark::Waits, Some(WorkerKind::SubThread));
            row.text = format!("{} at work", Kind::SubThread.count(kids.count()));
            return row;
        }
        let plan = self.plans.get(&t.id).filter(|p| p.1 > 0);
        let round = state.goals.get(&t.id).and_then(workers::round);
        let does = match (plan, round) {
            (Some((at, of, _)), _) => format!("Plan {at} of {of}"),
            (_, Some((round, _))) => round,
            _ => "Working".to_owned(),
        };
        match self.helpers(&t.id, state).count() {
            0 => row.text = does,
            n => {
                row.before = format!("{does} · ");
                row.kind = Some(WorkerKind::Helper);
                row.text = Kind::Helper.count(n);
            }
        }
        row
    }
}

pub type Works<'a> = HashMap<&'a ThreadId, usize>;

struct Row {
    before: String,
    kind: Option<WorkerKind>,
    text: String,
    mark: LineMark,
}

/// See `Progress`.
#[derive(Default)]
struct Says {
    text: String,
    below: String,
    at: u32,
    of: u32,
    since: Option<i64>,
}

/// What the sub-threads below a thread wait for, at any depth. Forks and side chats are none.
#[derive(Default)]
struct Kids<'a> {
    /// One that waits for the user, also where the project does not show that above.
    asks: Option<&'a Thread>,
    /// A limit after which one goes on by itself.
    limit: Option<&'a LimitStop>,
}

impl<'a> Kids<'a> {
    fn of(top: &ThreadId, state: &'a State) -> Self {
        let mut out = Self::default();
        // Most of the time there is none.
        let waits = |t: &Thread| t.status == ThreadStatus::NeedsYou;
        if state.limits.is_empty() && !state.threads.iter().any(waits) {
            return out;
        }
        let Some(top) = state.thread(top) else {
            return out;
        };
        for (t, _) in workers::under(top, &state.threads) {
            out.asks = out.asks.or(Some(t).filter(|t| waits(t)));
            let limit = state.limits.get(&t.id).filter(|s| resumes(s));
            out.limit = out.limit.or(limit);
        }
        out
    }
}

impl Mine {
    /// Nothing of it has worked for so long that a report would have come.
    fn late(&self, now: i64) -> bool {
        self.rests > 0 && now - self.rests > REPORT
    }

    /// Its own turn is over, but what was written here has not come to its end.
    fn goes(&self, state: &State, works: &Works) -> bool {
        if works.contains_key(&self.thread) || state.limits.get(&self.thread).is_some_and(resumes) {
            return true;
        }
        let kids = Kids::of(&self.thread, state);
        kids.asks.is_some() || kids.limit.is_some()
    }

    /// `Some(true)`: it works. `Some(false)`: it only waits for the user.
    fn stands(&self, state: &State, works: &Works) -> Option<bool> {
        let own = state.thread(&self.thread).map(|t| t.status);
        let own = own.filter(|_| !self.over);
        let kids = Kids::of(&self.thread, state);
        let runs = own == Some(ThreadStatus::Working)
            || works.contains_key(&self.thread)
            || kids.limit.is_some()
            || state.limits.get(&self.thread).is_some_and(resumes);
        let asks = own == Some(ThreadStatus::NeedsYou) || kids.asks.is_some();
        (runs || asks).then_some(runs && own != Some(ThreadStatus::NeedsYou))
    }
}

/// To go on in a sentence.
fn small(text: &str) -> String {
    let mut rest = text.chars();
    let first = rest.next().map(|c| c.to_ascii_lowercase());
    first.into_iter().chain(rest).collect()
}

/// "1 sub-thread, 1 helper below".
fn count(work: &Work, kinds: &[Kind]) -> String {
    let n = |k: &Kind| (*k, work.working().filter(|w| w.kind() == *k).count());
    let all = kinds.iter().map(n).filter(|(_, n)| *n > 0);
    let all: Vec<_> = all.map(|(k, n)| k.count(n)).collect();
    match all.is_empty() {
        true => String::new(),
        false => format!("{} below", all.join(", ")),
    }
}

/// Whether the widget counts a thread: as `counts` does, and also one that only waits for its
/// sub-threads or a limit.
pub fn shows(t: &Thread, state: &State, works: &Works) -> bool {
    let limit = || state.limits.get(&t.id).is_some_and(resumes);
    let waits = t.parent_id.is_none() && t.status == ThreadStatus::Idle;
    counts(t) || waits && (works.contains_key(&t.id) || limit())
}

/// Whether a thread is one of those that work or wait for the user. A sub-thread that works belongs
/// to the work of another.
fn counts(t: &Thread) -> bool {
    match t.status {
        _ if t.origin == Some(ThreadOrigin::Side) => false,
        ThreadStatus::NeedsYou => true,
        ThreadStatus::Working => t.parent_id.is_none(),
        ThreadStatus::Idle => false,
    }
}

/// Which task the agent is at, of how many, and what it is; nothing once all are done.
fn task(plan: &[PlanEntry]) -> Task {
    let done = plan.iter().filter(|e| e.status == PlanStatus::Completed);
    let done = done.count();
    if done == plan.len() {
        return Task::default();
    }
    let now = plan.iter().find(|e| e.status == PlanStatus::InProgress);
    let next = || plan.iter().find(|e| e.status == PlanStatus::Pending);
    let text = now.or_else(next).map_or("", |e| e.content.trim());
    (done as u32 + 1, plan.len() as u32, start(text, TEXT))
}

impl Inner {
    /// Whether it is another than when this was last asked. `phone`: `Listener::offset`.
    pub(crate) fn new_glance(&mut self, phone: &dyn Fn(i64) -> i32) -> bool {
        let mut all = std::mem::take(&mut self.live);
        for (id, live) in &mut all {
            if let Some(state) = self.state_of(id) {
                live.settle(state, now_ms());
            }
        }
        self.live = all;
        let now = self.glance(phone);
        let new = now != self.shown;
        self.shown = now;
        new
    }

    fn glance(&self, phone: &dyn Fn(i64) -> i32) -> Glance {
        let at = |at| crate::automations::at(at, now_ms(), phone);
        let known = self.computers.list.iter();
        let known: Vec<_> = known.map(|c| crate::computers::id(&c.pairing)).collect();
        let its: Vec<_> = known
            .iter()
            .filter_map(|id| Some((id, self.live.get(id)?)))
            .collect();
        let mut below = 0;
        let mut working = 0;
        let mut lead: Option<(i64, bool, Progress)> = None;
        for (id, live) in its.iter().copied().filter(|(_, l)| !l.mine.is_empty()) {
            let state = self.state_of(id);
            if state.is_some_and(|s| s.conn == Link::Unknown) {
                continue;
            }
            let works = state.map_or_else(Works::new, |s| workers::works_below(&s.threads));
            let mut kids = HashSet::new();
            for m in &live.mine {
                let its = state.and_then(|s| Some((s, s.thread(&m.thread)?)));
                let stands = match its {
                    Some((s, _)) => m.stands(s, &works),
                    // Its computer has not listed them yet.
                    None => m.works.then_some(true),
                };
                let Some(runs) = stands else { continue };
                working += u32::from(runs);
                let work = its.map(|(s, t)| live.work(t, s, &works));
                let work = work.unwrap_or_default();
                kids.extend(work.working().map(|w| w.of.clone()));
                if lead.as_ref().is_some_and(|(at, ..)| *at > m.at) {
                    continue;
                }
                let says = match its {
                    Some((s, t)) => live.says(m, t, s, &work, &at),
                    None => Says {
                        text: "Working".to_owned(),
                        since: Some(m.since).filter(|at| *at > 0),
                        ..Says::default()
                    },
                };
                let online = state.is_some_and(|s| s.conn == Link::Online);
                let name = self.computers.get(id).filter(|_| known.len() > 1);
                let its = Progress {
                    computer: id.clone(),
                    computer_name: name.map_or(String::new(), |c| c.name.clone()),
                    thread_id: m.thread.0.clone(),
                    title: m.title.clone(),
                    text: says.text,
                    below: says.below,
                    at: says.at,
                    of: says.of,
                    since: says.since,
                    heard: (!online).then_some(live.heard),
                };
                lead = Some((m.at, runs, its));
            }
            below += kids.len() as u32;
        }
        // One that turns this phone away has taken back what it said.
        let heard = |live: &Live, s: &State| live.heard > 0 && s.conn != Link::Unknown;
        let refused = |id: &str| self.state_of(id).is_some_and(|s| s.conn == Link::Unknown);
        let its = its.into_iter().filter_map(|(id, live)| {
            let state = self.state_of(id).filter(|s| heard(live, s))?;
            Some((id, live, state, workers::works_below(&state.threads)))
        });
        let its: Vec<_> = its.collect();
        let mut seen = Vec::new();
        for (id, live, state, works) in &its {
            let busy = state.threads.iter().filter(|t| shows(t, state, works));
            seen.extend(busy.map(|t| (*id, *live, *state, works, t)));
        }
        let waits = |t: &Thread| t.status == ThreadStatus::NeedsYou;
        seen.sort_by_key(|(.., t)| (!waits(t), std::cmp::Reverse(t.updated_at)));
        let away = seen.iter().filter(|(_, _, s, ..)| s.conn != Link::Online);
        let heard = away.map(|(_, live, ..)| live.heard).min();
        // That nothing goes on is old too, once no computer is there.
        let alone = its.iter().all(|(_, _, s, _)| s.conn != Link::Online);
        let last = its.iter().map(|(_, live, ..)| live.heard).max();
        let heard = heard.or(last.filter(|_| alone));
        let needs_you = seen.iter().filter(|(.., t)| waits(t)).count();
        let row = |(id, live, state, works, t): &(&String, &Live, &State, &Works, &Thread)| {
            let Row {
                before,
                kind,
                mut text,
                mark,
            } = live.row(t, state, works, &at);
            if let Some(c) = self.computers.get(id).filter(|_| known.len() > 1) {
                text = format!("{text} · {}", c.name);
            }
            Seen {
                computer: (*id).clone(),
                thread_id: t.id.0.clone(),
                title: start(&t.title, TEXT),
                before,
                kind,
                text,
                mark,
            }
        };
        Glance {
            others: working - u32::from(lead.as_ref().is_some_and(|(_, runs, _)| *runs)),
            lead: lead.map(|(.., its)| its),
            working,
            below,
            needs_you: needs_you as u32,
            at_work: (seen.len() - needs_you) as u32,
            rows: seen.iter().take(ROWS).map(row).collect(),
            heard,
            known: !its.is_empty(),
            refused: known.iter().any(|id| refused(id)),
        }
    }
}

#[uniffi::export]
impl Core {
    /// What to show outside the app. `Listener::glance` says when it has changed.
    pub fn glance(&self) -> Glance {
        lock(&self.inner).glance(&|at| self.listener.offset(at))
    }
}
