//! What the agents do that were last written to from this phone, for the lasting notification.
//!
//! The computer does not say who wrote a message. The phone knows its own ones: each comes back as
//! the event that begins its turn. Any other one that begins a turn (written on another device, by an
//! automation, or a sub-thread's report) takes the thread away from this phone.

use bunshn_protocol::{
    Event, MessageTo, PlanEntry, PlanStatus, Request, Role, STEERED, Thread, ThreadId,
    ThreadOrigin, ThreadStatus, Timeline, split_attachments,
};

use crate::model::State;
use crate::watch::start;
use crate::{Core, Inner, Link, lock, now_ms};

/// Messages that are followed until they begin a turn. One taken out of the queue never does.
const OUT: usize = 50;
/// Messages of a chat to look through for the one that began its turn.
const PAGE: u32 = 50;
/// Characters of a title and of a task: a notification has room for less.
const TEXT: usize = 200;

/// The thread that leads the notification: the one written to last.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Progress {
    pub computer: String,
    /// "" if the phone knows no other.
    pub computer_name: String,
    pub thread_id: String,
    pub title: String,
    /// What the agent is at, "" without a plan.
    pub task: String,
    /// Which task of how many that is; `of` is 0 without a plan.
    pub at: u32,
    pub of: u32,
    /// When it began, in Unix milliseconds.
    pub since: i64,
    /// The computer is away, and was last heard then.
    pub heard: Option<i64>,
}

/// What shows outside the app.
#[derive(uniffi::Record, Debug, Clone, PartialEq, Default)]
pub struct Glance {
    pub lead: Option<Progress>,
    /// How many agents work on something sent from this phone.
    pub working: u32,
    /// How many threads wait for the user, on all computers.
    pub needs_you: u32,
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
    /// When its turn began, 0 until it has.
    since: i64,
    /// See `task`.
    task: Task,
}

type Task = (u32, u32, String);

/// Of one computer, whether on screen or not.
#[derive(Debug, Default)]
pub struct Live {
    /// Sent from here, and not at work yet.
    out: Vec<(MessageTo, String, i64)>,
    mine: Vec<Mine>,
    /// The computer is asked whether these are still the last written to; until it has said so,
    /// what it repeats of earlier says nothing about them.
    asked: Vec<(ThreadId, i64)>,
    /// When the computer last said something.
    heard: i64,
}

fn bare(text: &str) -> String {
    split_attachments(text).1.trim().to_owned()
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

    pub fn hears(&mut self) {
        self.heard = now_ms();
    }

    fn find(&mut self, id: &ThreadId) -> Option<&mut Mine> {
        self.mine.iter_mut().find(|m| m.thread == *id)
    }

    /// Note an event that `state` is about to take in.
    pub fn note(&mut self, e: &Event, state: &State) {
        if crate::log::of(e).is_some_and(|id| self.asked.iter().any(|(a, _)| a == id)) {
            return;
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
                self.mine.retain(|m| m.thread != *thread_id);
                if let Some((_, text, at)) = sent {
                    self.begin(t, text, at, 0, Task::default());
                }
            }
            Event::TurnCompleted { thread_id, .. } | Event::ThreadDeleted { thread_id } => {
                self.mine.retain(|m| m.thread != *thread_id);
            }
            Event::PlanUpdated { thread_id, entries } => {
                if let Some(m) = self.find(thread_id) {
                    m.task = task(entries);
                }
            }
            Event::ThreadUpdated(t) => {
                if let Some(m) = self.find(&t.id) {
                    m.title = start(&t.title, TEXT);
                    m.works = t.status == ThreadStatus::Working;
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

    fn begin(&mut self, t: Option<&Thread>, text: String, at: i64, since: i64, task: Task) {
        // A side chat only answers a question about its thread.
        let Some(t) = t.filter(|t| t.origin != Some(ThreadOrigin::Side)) else {
            return;
        };
        let works = t.status == ThreadStatus::Working;
        self.mine.push(Mine {
            thread: t.id.clone(),
            text,
            at,
            title: start(&t.title, TEXT),
            works,
            since: if works && since == 0 { now_ms() } else { since },
            task,
        });
    }

    /// A whole list took the place of what was missed.
    pub fn listed(&mut self, state: &State) {
        self.mine.retain_mut(|m| {
            let t = state.thread(&m.thread);
            let t = t.filter(|t| t.status != ThreadStatus::Idle);
            m.works = t.is_some_and(|t| t.status == ThreadStatus::Working);
            t.is_some()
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
                task: Task::default(),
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
        let last = chat.messages.iter().rev().find(user);
        if last.is_some_and(|l| bare(&l.text) != m.text) {
            // Another one that was asked for may have been found to be the last.
            self.mine.retain(|x| x.thread != m.thread || x.at != m.at);
            return;
        }
        // It is still in the queue, or its turn is so long that it is not on the page.
        if last.is_none() && m.since == 0 {
            return;
        }
        let since = last.map_or(m.since, |l| l.created_at.min(now_ms()));
        let its = |o: &(MessageTo, String, i64)| {
            o.0 == MessageTo::Thread(m.thread.clone()) && o.1 == m.text
        };
        self.out.retain(|o| !its(o));
        self.mine.retain(|x| x.thread != m.thread);
        let t = state.thread(&m.thread);
        let t = t.filter(|t| t.status != ThreadStatus::Idle);
        let task = chat.plan.as_deref().map(task).unwrap_or_default();
        self.begin(t, m.text, m.at, since, task);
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
    /// Whether it is another than when this was last asked.
    pub(crate) fn new_glance(&mut self) -> bool {
        let now = self.glance();
        let new = now != self.shown;
        self.shown = now;
        new
    }

    fn glance(&self) -> Glance {
        let known = self.computers.list.iter();
        let known: Vec<_> = known.map(|c| crate::computers::id(&c.pairing)).collect();
        let its = known.iter().filter_map(|id| Some((id, self.live.get(id)?)));
        let all = its.flat_map(|(id, live)| live.mine.iter().map(move |m| (id, live, m)));
        let working: Vec<_> = all.filter(|(.., m)| m.works).collect();
        let lead = working.iter().max_by_key(|(.., m)| m.at);
        let lead = lead.map(|(id, live, m)| {
            let (at, of, task) = m.task.clone();
            let online = self.state_of(id).is_some_and(|s| s.conn == Link::Online);
            let name = self.computers.get(id).filter(|_| known.len() > 1);
            Progress {
                computer: (*id).clone(),
                computer_name: name.map_or(String::new(), |c| c.name.clone()),
                thread_id: m.thread.0.clone(),
                title: m.title.clone(),
                task,
                at,
                of,
                since: m.since,
                heard: (!online).then_some(live.heard),
            }
        });
        let waits = known.iter().filter_map(|id| self.state_of(id));
        let waits = waits.flat_map(|s| &s.threads);
        let waits = waits.filter(|t| t.status == ThreadStatus::NeedsYou);
        Glance {
            lead,
            working: working.len() as u32,
            needs_you: waits.count() as u32,
        }
    }
}

#[uniffi::export]
impl Core {
    /// What to show outside the app. `Listener::glance` says when it has changed.
    pub fn glance(&self) -> Glance {
        lock(&self.inner).glance()
    }
}
