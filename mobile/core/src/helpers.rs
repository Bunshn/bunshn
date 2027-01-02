//! A harness's own sub-agent that the user has open (`bunshn_client::helpers`): its steps and
//! messages, as a chat to read. Nothing of it is kept on the phone.

use bunshn_client::helpers::{Known, Open};
use bunshn_client::workers::{self as shared, State as Stands, is_helper};
use bunshn_protocol::{Request, ThreadId};

use crate::chat::{Chat, Detail, Item, Shown};
use crate::log::{Log, Row, Step};
use crate::model::State;
use crate::turns;
use crate::{Core, Inner, Pending, Reply, Response, Status, draw_new_diagrams, lock};

#[derive(Default)]
pub struct Helpers {
    pub known: Known,
    /// The connection whose server announced `ShowsHelpers`.
    pub shows: Option<u64>,
    /// The open one last; before it those that it was opened from.
    views: Vec<View>,
    /// The thread whose helpers were asked for.
    listed: Option<ThreadId>,
}

struct View {
    open: Open,
    /// Its row when it was opened, for when the chat that has it is not loaded any more.
    was: shared::Worker,
    /// `open.timeline` as a chat.
    log: Log,
}

impl Helpers {
    /// There are steps of it to open, and a computer to ask.
    pub fn opens(&self, thread: &ThreadId, call: &str) -> bool {
        self.shows.is_some() && self.known.opens(thread, call)
    }

    /// The connection is gone: what was asked is asked again on the next one.
    pub fn offline(&mut self) {
        (self.shows, self.listed) = (None, None);
        self.views.iter_mut().for_each(|v| v.open.lost());
    }

    /// Another chat is on screen.
    pub fn close(&mut self) {
        self.views.clear();
        self.listed = None;
    }

    /// Those of threads that are gone close.
    pub fn keep(&mut self, there: impl Fn(&ThreadId) -> bool) {
        self.views.retain(|v| there(&v.open.thread));
    }

    pub fn shown(&self) -> bool {
        !self.views.is_empty()
    }

    fn top_is(&self, thread: &ThreadId, call: &str) -> bool {
        self.views.last().is_some_and(|v| v.open.is(thread, call))
    }

    /// Where `call` of `thread` is, if news of it is wanted: 0 on screen, 1 the one it was opened
    /// from, which has the step that says how it ended.
    fn near(&self, thread: &ThreadId, call: &str) -> Option<usize> {
        let mut two = self.views.iter().rev().take(2);
        two.position(|v| v.open.is(thread, call))
    }

    /// The logs of the open ones, the top one first.
    pub fn logs(&self) -> impl Iterator<Item = (&ThreadId, &Log)> {
        self.views.iter().rev().map(|v| (&v.open.thread, &v.log))
    }

    /// The rows of the one on screen.
    pub fn rows(&self) -> Option<&[Row]> {
        self.views.last().map(|v| &v.log.rows[..])
    }

    /// Open or fold a turn or a line of the one on screen; `false` if none is.
    pub fn fold(&mut self, key: &str, open: bool) -> bool {
        let top = self.views.last_mut();
        top.map(|v| v.log.folds.insert(key.to_owned(), open))
            .is_some()
    }
}

/// The step `call` of a chat, and whether it is of the latest turn.
fn called<'a>(log: &'a Log, call: &str) -> Option<(&'a Step, bool)> {
    let latest = log.latest();
    let mut rows = log.rows.iter().enumerate().rev();
    rows.find_map(|(i, r)| match r {
        Row::Step(s) if s.call_id == call => Some((s, i >= latest)),
        _ => None,
    })
}

impl State {
    /// The thread whose files the chat on screen names.
    pub fn shown_thread(&self) -> Option<ThreadId> {
        let helper = self.helpers.views.last().map(|v| v.open.thread.clone());
        helper.or_else(|| self.open_thread().map(|t| t.id.clone()))
    }
}

impl Inner {
    fn shows_helpers(&self) -> bool {
        self.state.helpers.shows == Some(self.conn) && self.online() && self.looking
    }

    /// Ask what the helpers of the open thread did last, once, and only if its chat has one.
    pub fn list_helpers(&mut self) {
        if !self.shows_helpers() {
            return;
        }
        let Some(id) = self.state.open_thread().map(|t| &t.id) else {
            return;
        };
        let has = |log: &Log| {
            let its = |r: &Row| matches!(r, Row::Step(s) if is_helper(&s.name));
            log.rows.iter().any(its)
        };
        if self.state.helpers.listed.as_ref() == Some(id) || !self.state.log().is_some_and(has) {
            return;
        }
        let thread_id = id.clone();
        self.state.helpers.listed = Some(thread_id.clone());
        let req = Request::GetHelpers {
            thread_id: thread_id.clone(),
        };
        self.request(req, Pending::Helpers(thread_id));
    }

    /// The app is on the screen again: nothing was told of the helpers meanwhile.
    pub fn helpers_back(&mut self) {
        self.state.helpers.listed = None;
        self.ask_helper();
        self.list_helpers();
    }

    /// Ask for what is new of the helper on screen, and of the one it was opened from.
    pub fn ask_helper(&mut self) {
        self.ask_view(0);
        self.ask_view(1);
    }

    /// Of the view `down` below the top.
    fn ask_view(&mut self, down: usize) {
        if !self.shows_helpers() {
            return;
        }
        let Some(v) = self.state.helpers.views.iter_mut().rev().nth(down) else {
            return;
        };
        let what = Pending::Helper(v.open.thread.clone(), v.open.call_id.clone());
        if let Some(req) = v.open.ask() {
            self.request(req, what);
        }
    }

    /// `call` of `thread` may have changed.
    pub fn helper_changed(&mut self, thread: &ThreadId, call: &str) {
        if let Some(down) = self.state.helpers.near(thread, call) {
            self.ask_view(down);
        }
    }

    pub fn came_helper(&mut self, thread: ThreadId, call: String, reply: Reply) {
        let shows = self.shows_helpers();
        let near = self.state.helpers.near(&thread, &call).is_some();
        let State {
            helpers,
            projects,
            threads,
            ..
        } = &mut self.state;
        let mut views = helpers.views.iter_mut();
        let Some(v) = views.find(|v| v.open.is(&thread, &call)) else {
            return;
        };
        let Ok(Response::Helper(new)) = reply else {
            return v.open.lost();
        };
        let next = v.open.take(new);
        let at = crate::log::Place {
            id: &thread,
            projects,
            threads,
        };
        let folds = std::mem::take(&mut v.log.folds);
        v.log = Log::helper(&v.open.timeline, &at);
        v.log.folds = folds;
        match next {
            Some(req) if near && shows => self.request(req, Pending::Helper(thread, call)),
            Some(_) => v.open.lost(),
            None => {}
        }
    }

    /// The chat of the helper on screen: as a sub-thread's, to read only.
    pub fn helper_chat(&self, detail: Detail) -> Option<Chat> {
        let (v, under) = self.state.helpers.views.split_last()?;
        let thread = &v.open.thread;
        let t = self.state.thread(thread)?;
        let parent = match under.last() {
            Some(up) => Some(&up.log),
            None => self.state.logs.get(thread),
        };
        let works = t.status != bunshn_protocol::ThreadStatus::Idle;
        let call = &v.open.call_id;
        let its = match parent.and_then(|log| called(log, call)) {
            Some((s, latest)) => self.state.helper_worker(thread, s, works && latest),
            None => shared::Worker {
                state: Stands::Ended,
                began: None,
                ..v.was.clone()
            },
        };
        let running = its.state == Stands::Working;
        let head = self.state.worker(its);
        let chat = turns::Chat {
            log: &v.log,
            // The steps are what one came for.
            detail: match detail {
                Detail::Minimal => Detail::Summarised,
                d => d,
            },
            part: 0,
            cut: false,
            idle: !running,
            sought: None,
            numbers: turns::numbers(&v.log),
            reports: Default::default(),
            folds: Some(&v.log.folds),
            helper: Some(thread),
        };
        let mut items = self.laid_out(&chat);
        if v.open.cut {
            let text = "Earlier steps are not kept".to_owned();
            items.insert(0, Shown::plain("cut".to_owned(), Item::Note { text }));
        }
        Some(Chat {
            key: format!("helper {} {call}", thread.0),
            thread_id: thread.0.clone(),
            title: head.title.clone(),
            helper: Some(head),
            sends_offline: false,
            setup: None,
            runs: None,
            project: String::new(),
            branch: String::new(),
            status: Status::Idle,
            refilled: 0,
            first: None,
            part: 0,
            newer: None,
            spot: String::new(),
            went: 0,
            items,
            error: String::new(),
            signed_out: String::new(),
            sign_in: String::new(),
            hold: None,
            plan: None,
            queued: Vec::new(),
            used: None,
            changes: 0,
            files: Vec::new(),
            remarks: Vec::new(),
            waits: String::new(),
            missing: false,
        })
    }

    /// Back from a helper to what it was opened from; `false` if none is open.
    pub fn leave_helper(&mut self) -> bool {
        if self.state.helpers.views.pop().is_none() {
            return false;
        }
        if let Some(v) = self.state.helpers.views.last_mut() {
            v.open.lost();
        }
        self.ask_helper();
        self.read();
        true
    }
}

#[uniffi::export]
impl Core {
    /// Read the steps of a helper (`Worker::opens`), by `Worker::under` and `Worker::id`. It is
    /// `chat` until `leave`.
    pub fn open_helper(&self, under: String, id: String) {
        let mut me = lock(&self.inner);
        let thread = ThreadId(under);
        if me.state.helpers.top_is(&thread, &id) {
            return;
        }
        // A step of the open one, else of a thread's chat.
        let inner = me.state.helpers.views.last();
        let mut found = inner.and_then(|v| called(&v.log, &id));
        if found.is_none() {
            me.state.helpers.views.clear();
            found = me.state.logs.get(&thread).and_then(|log| called(log, &id));
        }
        let Some((s, _)) = found else { return };
        let was = me.state.helper_worker(&thread, s, false);
        me.state.helpers.views.push(View {
            open: Open::new(thread, id),
            was,
            log: Log::default(),
        });
        me.ask_helper();
        draw_new_diagrams(&mut me, &self.inner, &self.listener);
        drop(me);
        self.listener.changed();
    }
}

#[cfg(test)]
mod tests;
