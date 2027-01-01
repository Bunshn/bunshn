//! The open chat somewhere before its end: at a message that a search found, or that has what the
//! user looks for in this chat. The messages around it stand beside the chat's own `Log`, which goes
//! on with what is new.

use bunshn_client::find::{self, Term};
use bunshn_protocol::{
    ErrorCode, FoundMessage, MessageTo, NoteCard, ProtoError, Request, Response, ThreadId,
    Timeline, TurnInfo,
};

use crate::log::Log;
use crate::model::State;
use crate::{Core, Inner, PAGE, Pending, draw_new_diagrams, lock};

/// Messages on each side of the one that is gone to.
const SIDE: u32 = 40;

#[derive(Default)]
pub struct Around {
    part: Option<Part>,
    /// Where to go, until its messages are here.
    goal: Option<Goal>,
    /// Its messages were asked for: once, or a request that ends the connection would do so forever.
    asked: bool,
    /// The message that was gone to last.
    at: Option<Goal>,
    find: Option<Find>,
    /// Counts what was gone to, and the parts.
    pub went: u32,
}

impl Around {
    /// The chat is left.
    pub fn close(&mut self) {
        // Never the number of an earlier part again.
        *self = Around {
            went: self.went,
            ..Default::default()
        };
    }
}

struct Part {
    thread: ThreadId,
    log: Log,
    /// Its last message, when there are newer ones, and when the cards of the next page begin.
    newer: Option<(i64, i64)>,
    no: u32,
}

#[derive(Debug, Clone, PartialEq)]
struct Goal {
    thread: ThreadId,
    /// 0 for the end of the thread.
    message: i64,
    /// What is looked for in it.
    terms: Vec<Term>,
}

/// What the user looks for in the open chat.
struct Find {
    thread: ThreadId,
    text: String,
    /// The messages that have it, oldest first; `None` until the computer has said.
    found: Option<Vec<FoundMessage>>,
    /// The computer was asked: once.
    asked: bool,
    at: usize,
}

/// How far a look through the open chat has come (`Core::find`).
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct FindAt {
    /// The message it is at, from the newest: 1 is the last. 0 while there is none.
    pub at: u32,
    pub of: u32,
    /// The computer has not said yet.
    pub waiting: bool,
}

/// Where the open chat is (`Chat`).
#[derive(Default)]
pub struct Where {
    /// Which part it shows, 0 for its end.
    pub part: u32,
    pub newer: Option<i64>,
    /// The row that was gone to.
    pub row: Option<usize>,
}

impl State {
    /// What the open chat shows: its end, or a part before that.
    pub fn shown_log(&self) -> Option<&Log> {
        self.part().map(|p| &p.log).or_else(|| self.log())
    }

    fn part(&self) -> Option<&Part> {
        let part = self.around.part.as_ref();
        part.filter(|p| self.is_open(&p.thread))
    }

    pub fn whereabouts(&self) -> Where {
        let part = self.part();
        let at = self.around.at.as_ref();
        let at = at.filter(|g| self.is_open(&g.thread));
        let log = self.shown_log();
        Where {
            part: part.map_or(0, |p| p.no),
            newer: part.and_then(|p| p.newer).map(|(id, _)| id),
            row: at.and_then(|g| log?.row_of(g.message, &g.terms)),
        }
    }

    /// Back to the end of the open chat.
    pub fn leave_part(&mut self) {
        self.around.part = None;
        self.around.goal = None;
    }

    pub fn part_turns(&mut self, id: &ThreadId, turns: &[TurnInfo]) {
        let part = self.around.part.as_mut();
        if let Some(part) = part.filter(|p| p.thread == *id) {
            part.log.turns = turns.to_vec();
        }
    }
}

impl State {
    /// A card about a note changed: the part that is shown may have it too.
    pub fn part_note(&mut self, id: &ThreadId, card: &NoteCard) {
        let part = self.around.part.as_mut().filter(|p| p.thread == *id);
        let memos = part.map(|p| p.log.memos.iter_mut());
        for its in memos.into_iter().flatten().filter(|c| c.id == card.id) {
            its.clone_from(card);
        }
    }
}

impl Inner {
    fn go_to(&mut self, goal: Goal) {
        self.state.helpers.close();
        self.state.around.goal = Some(goal);
        self.state.around.asked = false;
        self.seek();
    }

    /// Get on with what is looked for: called whenever something was heard.
    pub fn seek(&mut self) {
        if let Some(id) = self.state.around.goal.as_ref().map(|g| g.thread.clone()) {
            match &self.state.open {
                Some(MessageTo::Thread(open)) if *open == id => {}
                // A computer that was just switched to has to send its list first.
                None if self.state.thread(&id).is_some() => {
                    let goal = self.state.around.goal.take();
                    self.open(MessageTo::Thread(id));
                    self.state.around.goal = goal;
                }
                None if !self.state.listed => return,
                _ => self.state.around.goal = None,
            }
        }
        self.state.around.goal.take_if(|g| g.message == 0);
        if let Some(goal) = self.state.around.goal.clone() {
            let here = self.state.shown_log();
            if here.is_some_and(|log| log.row_of(goal.message, &goal.terms).is_some()) {
                self.arrive(goal);
            } else {
                self.ask_around(&goal);
            }
        }
        let (online, waits) = (
            self.online(),
            self.pending
                .values()
                .any(|p| matches!(p, Pending::Found(..))),
        );
        if let Some(f) = &mut self.state.around.find
            && f.found.is_none()
            && !waits
        {
            if f.asked {
                f.found = Some(Vec::new());
                self.error = "Could not search this chat. Try again.".to_owned();
                return;
            }
            if !online {
                return;
            }
            f.asked = true;
            let (thread_id, text) = (f.thread.clone(), f.text.clone());
            let what = Pending::Found(thread_id.clone(), text.clone());
            let before = None;
            self.request(
                Request::FindInThread {
                    thread_id,
                    text,
                    before,
                },
                what,
            );
        }
    }

    fn arrive(&mut self, goal: Goal) {
        self.state.around.goal = None;
        // A turn that was folded opens for it.
        self.state
            .on_log(&goal.thread, |log, _| log.folds.retain(|_, open| *open));
        self.state.around.at = Some(goal);
        self.state.around.went += 1;
    }

    fn ask_around(&mut self, goal: &Goal) {
        let (thread_id, at) = (goal.thread.clone(), goal.message);
        let its = |p: &Pending| matches!(p, Pending::Around(of, m) if *of == thread_id && *m == at);
        if self.pending.values().any(its) {
            return;
        }
        if self.state.around.asked {
            self.state.around.goal = None;
            self.error = "Could not open that message. Try again.".to_owned();
            return;
        }
        if !self.online() {
            return;
        }
        self.state.around.asked = true;
        let what = Pending::Around(thread_id.clone(), at);
        let req = Request::GetTimelineAround {
            thread_id,
            at,
            before: SIDE,
            after: SIDE,
        };
        self.request(req, what);
    }

    /// The messages around the one that is gone to.
    pub fn came_around(&mut self, id: ThreadId, at: i64, reply: Result<Response, ProtoError>) {
        let goal = self.state.around.goal.clone();
        let Some(goal) = goal.filter(|g| g.thread == id && g.message == at) else {
            return;
        };
        let (timeline, more, users_before) = match reply {
            Ok(Response::TimelinePage {
                timeline,
                more,
                users_before,
            }) => (timeline, more, users_before),
            Ok(_) => return,
            Err(e) => {
                self.state.around.goal = None;
                self.error = match e.code {
                    ErrorCode::NotFound => "That message is not there any more.".to_owned(),
                    _ => e.message,
                };
                return;
            }
        };
        let behind = timeline.messages.iter().filter(|m| m.id > at).count();
        let end = behind < SIDE as usize;
        let last = timeline.messages.last().map(|m| (m.id, m.created_at));
        let mut log = Log::part(&timeline, more, users_before, end, &self.state.place(&id));
        if let Some(live) = self.state.logs.get(&id) {
            log.turns.clone_from(&live.turns);
        }
        self.state.around.part = Some(Part {
            thread: id,
            log,
            newer: last.filter(|_| !end),
            no: self.state.around.went + 1,
        });
        self.arrive(goal);
    }

    /// The messages before the first one that was here.
    pub fn came_earlier(&mut self, id: ThreadId, before: i64, t: Timeline, more: bool, users: u32) {
        if let Some(mut part) = self.state.around.part.take() {
            let its = part.thread == id && part.log.earlier == Some(before);
            if its {
                part.log.prepend(&t, more, users, &self.state.place(&id));
            }
            self.state.around.part = Some(part);
            if its {
                return;
            }
        }
        self.state.on_log(&id, |log, at| {
            if log.earlier == Some(before) {
                log.prepend(&t, more, users, at);
            }
        });
    }

    /// The messages behind the part that is shown.
    pub fn came_later(&mut self, id: ThreadId, at: i64, reply: Result<Response, ProtoError>) {
        let Some(mut part) = self.state.around.part.take() else {
            return;
        };
        if part.thread == id
            && let Some((last, from)) = part.newer.filter(|n| n.0 == at)
            && let Ok(Response::TimelinePage { mut timeline, .. }) = reply
        {
            timeline.messages.retain(|m| m.id > last);
            timeline.tool_calls.retain(|c| c.after_message_id > last);
            let end = timeline.messages.len() < PAGE as usize;
            let next = timeline.messages.last().map(|m| m.id);
            let from = part
                .log
                .append(&timeline, from, end, &self.state.place(&id));
            part.newer = next.filter(|_| !end).map(|id| (id, from));
        }
        self.state.around.part = Some(part);
    }

    /// The messages in which something was looked for.
    pub fn came_found(&mut self, id: ThreadId, text: String, reply: Result<Response, ProtoError>) {
        let find = self.state.around.find.as_mut();
        let Some(f) = find.filter(|f| f.thread == id && f.text == text) else {
            return;
        };
        let found = match reply {
            Ok(Response::Found(found)) => found,
            Ok(_) => Vec::new(),
            Err(e) => {
                self.error = e.message;
                Vec::new()
            }
        };
        f.at = found.len().saturating_sub(1);
        f.found = Some(found);
        self.look_at_found();
    }

    fn look_at_found(&mut self) {
        let Some(f) = &self.state.around.find else {
            return;
        };
        if let Some(m) = f.found.as_ref().and_then(|all| all.get(f.at)) {
            let goal = Goal {
                thread: f.thread.clone(),
                message: m.id,
                terms: find::literal(&f.text).into_iter().collect(),
            };
            self.go_to(goal);
        }
    }

    /// Open a thread at a message that has what `query` says; 0 for its end.
    pub fn open_at(&mut self, id: ThreadId, message: i64, query: &str) {
        self.state.close();
        self.error.clear();
        self.go_to(Goal {
            thread: id,
            message,
            terms: find::terms(query),
        });
    }
}

#[uniffi::export]
impl Core {
    /// Get the messages behind the last one of the part that is shown.
    pub fn later(&self) {
        let mut me = lock(&self.inner);
        let asked = |p: &Pending| matches!(p, Pending::Later(..));
        let part = me.state.part();
        let next = part.and_then(|p| Some((p.thread.clone(), p.newer?.0)));
        if let Some((thread_id, at)) = next
            && me.online()
            && !me.pending.values().any(asked)
        {
            let what = Pending::Later(thread_id.clone(), at);
            let req = Request::GetTimelineAround {
                thread_id,
                at,
                before: 0,
                after: PAGE,
            };
            me.request(req, what);
        }
    }

    /// From a part of the open chat back to its end.
    pub fn latest(&self) {
        let mut me = lock(&self.inner);
        me.state.leave_part();
        draw_new_diagrams(&mut me, &self.inner, &self.listener);
        drop(me);
        self.listener.changed();
    }

    /// Look for `text` in the open chat, as it stands there, and go to the newest message that has
    /// it. "" ends the look; the chat stays where it is.
    pub fn find(&self, text: String) {
        let mut me = lock(&self.inner);
        let thread = me.state.open_thread().map(|t| t.id.clone());
        me.state.around.goal = None;
        me.state.around.at = None;
        me.state.around.find = thread
            .filter(|_| find::literal(&text).is_some())
            .map(|thread| Find {
                thread,
                text,
                found: None,
                asked: false,
                at: 0,
            });
        me.seek();
        drop(me);
        self.listener.changed();
    }

    /// Go to the next message that has it, `up` to the one before.
    pub fn find_next(&self, up: bool) {
        let mut me = lock(&self.inner);
        if let Some(f) = &mut me.state.around.find {
            let last = f
                .found
                .as_ref()
                .map_or(0, |all| all.len().saturating_sub(1));
            f.at = match up {
                true => f.at.saturating_sub(1),
                false => (f.at + 1).min(last),
            };
        }
        me.look_at_found();
        draw_new_diagrams(&mut me, &self.inner, &self.listener);
        drop(me);
        self.listener.changed();
    }

    pub fn found(&self) -> FindAt {
        let me = lock(&self.inner);
        let find = me.state.around.find.as_ref();
        let find = find.filter(|f| me.state.is_open(&f.thread));
        let of = find
            .and_then(|f| f.found.as_ref())
            .map_or(0, |all| all.len());
        FindAt {
            at: find.map_or(0, |f| of.saturating_sub(f.at)) as u32,
            of: of as u32,
            waiting: find.is_some_and(|f| f.found.is_none()),
        }
    }
}
