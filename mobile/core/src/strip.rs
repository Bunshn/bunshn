//! What waits for the user below the open thread: the strip above the message box, and the sheet
//! that a request of a thread further down is read and answered in.

use std::time::{Duration, Instant};

use bunshn_client::asks::{self, Asked, QUIET, Reading, Tree, name, waited};
use bunshn_client::unsent::{answer, answers_in};
use bunshn_protocol::{
    Approval, ApprovalId, ErrorCode, HalfAnswer, MessageTo, Response, ThreadId, Unsent,
};

use crate::chat::{Ask, Branch, LineKind};
use crate::computers::Computer;
use crate::model::State;
use crate::{Core, Inner, Link, Pending, Reply, lock, now_ms, watch};

/// The oldest request below the open thread.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Strip {
    /// From the open thread down to the one that asks, which is last.
    pub path: Vec<String>,
    /// What the last one is.
    pub is: Branch,
    /// The first line of what it asks. A row has no room for all of it, so nothing can be allowed
    /// there.
    pub what: String,
    /// How many requests wait.
    pub count: u32,
}

/// The request that is read in a sheet. `Core::sheet_ask` has all of it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Sheet {
    /// "" until the computer has said what it asks.
    pub id: String,
    pub thread_id: String,
    /// From the top down to the thread that asks, which is last.
    pub path: Vec<String>,
    /// All of it is here.
    pub loaded: bool,
    /// It can be answered now.
    pub live: bool,
    /// Milliseconds until `live` may change by itself: the answer before it has just been
    /// given, or another device has changed what is filled in.
    pub quiet: u32,
    /// How it ended without this phone, "" while it waits.
    pub over: String,
    /// Why the answer to it did not arrive, or it did not load.
    pub why: String,
    /// The answer to another request did not arrive, "" if none failed.
    pub failed: String,
    /// Goes up when `Core::sheet_ask` has answers that were not filled in on it (`Ask::filled`).
    pub filled: u32,
    /// Its place in the line, from 1; 0 if it no longer waits.
    pub at: u32,
    pub count: u32,
    /// The thread that asks the one after it, from the open thread down; empty for the last one.
    pub next: Vec<String>,
}

/// How the user hears of a request.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Reach {
    /// No open chat shows it.
    Notify,
    /// The open chat has it in its strip: that is seen, but not heard.
    Strip,
    /// It is what the open chat ends with.
    Here,
}

/// The open sheet.
#[derive(Debug)]
pub struct Open {
    pub read: Reading,
    /// What was filled in, to be read also once it is over.
    said: Unsent,
    /// The answer to another one did not arrive.
    failed: String,
    /// What the agent wrote before it asked, where the chat of its thread is not here.
    says: String,
    /// The computer is asked what it says, on this connection.
    sent: bool,
}

impl From<Reading> for Open {
    fn from(read: Reading) -> Self {
        let id = read.id.clone().unwrap_or_else(|| ApprovalId(String::new()));
        let to = MessageTo::Answer(read.thread.clone(), id);
        Open {
            read,
            said: Unsent::nothing(to),
            failed: String::new(),
            says: String::new(),
            sent: false,
        }
    }
}

impl Open {
    /// Its request, while that can be answered.
    pub fn asks(&self) -> Option<&Approval> {
        self.read.ask.as_ref().filter(|_| self.read.over.is_none())
    }
}

/// The first line of what is asked.
pub fn what(ask: Ask) -> String {
    let said = |l: &&crate::chat::AskLine| l.kind != LineKind::Name && !l.text.trim().is_empty();
    // The command says more than its description, which comes before it.
    let code = |l: &&crate::chat::AskLine| l.kind == LineKind::Code && said(l);
    let lines = &ask.lines;
    let line = lines.iter().find(code).or_else(|| lines.iter().find(said));
    let line = line.map(|l| l.text.trim_start_matches("$ ").to_owned());
    let question = ask.questions.into_iter().next().map(|q| q.text);
    let parts = [Some(ask.title), line, question];
    let parts: Vec<_> = parts
        .into_iter()
        .flatten()
        .filter(|p| !p.is_empty())
        .collect();
    let line = parts.join("  ").replace('\n', " ⏎ ");
    line.chars().take(200).collect()
}

impl State {
    /// The requests below a thread, the oldest first.
    pub fn line(&self, below: &ThreadId) -> Vec<Asked> {
        // Most of the time there is none.
        if !self.threads.iter().any(asks::waits) {
            return Vec::new();
        }
        let mut out = Vec::new();
        for t in Tree::new(&self.threads).waiting_below(below, &self.off) {
            match self.asks.get(&t.id) {
                Some(its) => {
                    let ids = its.ids().filter(|id| !self.answering.contains(id));
                    out.extend(ids.map(|id| (t.id.clone(), Some(id.clone()))));
                }
                // One that has just been answered waits for nothing.
                None if self.unasked.contains_key(&t.id) => out.push((t.id.clone(), None)),
                None => {}
            }
        }
        asks::line_up(&mut out);
        out
    }

    /// The same, below the open thread.
    fn open_line(&self) -> Vec<Asked> {
        let open = self.open_thread();
        open.map_or_else(Vec::new, |t| self.line(&t.id))
    }

    fn way(&self, id: &ThreadId, from: Option<&ThreadId>) -> Vec<String> {
        Tree::new(&self.threads).path(id, from, &self.projects)
    }

    /// `seen`: the requests whose cards are all on the screen.
    pub fn strip(&self, seen: &[String]) -> Option<Strip> {
        let mut line = self.open_line();
        line.retain(|(_, id)| id.as_ref().is_none_or(|id| !seen.contains(&id.0)));
        let (thread, id) = line.first()?;
        let open = self.open_thread().map(|t| &t.id);
        // Shortened, or left out if it is long: it is only a line.
        let ask = id.as_ref().and_then(|id| self.asks.get(thread)?.get(id));
        let what = match ask {
            Some(a) if !a.input_json.is_empty() || !a.questions.is_empty() => {
                what(Ask::new(a, &self.place(thread)))
            }
            _ => "Needs you".to_owned(),
        };
        Some(Strip {
            path: self.way(thread, open),
            is: self.thread(thread).map_or(Branch::SubThread, Branch::of),
            what,
            count: line.len() as u32,
        })
    }

    /// What the card of a sub-thread says of the threads below it: who asks first, and how many do.
    pub fn below(&self, id: &ThreadId) -> (String, u32) {
        let line = self.line(id);
        let who = line.first().and_then(|(t, _)| self.thread(t));
        let who = who.map_or(String::new(), name);
        let mut threads: Vec<_> = line.into_iter().map(|(t, _)| t).collect();
        threads.sort_by(|a, b| a.0.cmp(&b.0));
        threads.dedup();
        (who, threads.len() as u32)
    }

    fn sheet(&self, now: Instant) -> Option<Sheet> {
        let open = self.reading.as_ref()?;
        let r = &open.read;
        let line = self.open_line();
        let at = line.iter().position(|(t, id)| match &r.id {
            Some(_) => *id == r.id,
            None => *t == r.thread,
        });
        let next = match at {
            Some(at) => line.get(at + 1),
            None => line.first(),
        };
        let from = self.open_thread().map(|t| &t.id);
        let rest = self.rest(now);
        let quiet = r.quiet(now).max(rest);
        Some(Sheet {
            id: r.id.as_ref().map_or(String::new(), |id| id.0.clone()),
            thread_id: r.thread.0.clone(),
            path: self.way(&r.thread, None),
            loaded: r.ask.is_some(),
            live: self.conn == Link::Online && r.open(now).is_some() && rest.is_none(),
            quiet: quiet.map_or(0, |left| left.as_millis() as u32 + 1),
            over: r.over.map_or("", |o| o.words()).to_owned(),
            why: r.why.clone(),
            failed: open.failed.clone(),
            filled: self.filled,
            at: at.map_or(0, |at| at as u32 + 1),
            count: line.len() as u32,
            next: next.map_or_else(Vec::new, |(t, _)| self.way(t, from)),
        })
    }

    pub fn reach(&self, id: &ThreadId) -> Reach {
        if self.is_open(id) {
            return Reach::Here;
        }
        let Some(open) = self.open_thread() else {
            return Reach::Notify;
        };
        let shown = self
            .thread(id)
            .is_some_and(|t| !self.off.contains(&t.project_id));
        let above = Tree::new(&self.threads).above(id);
        match shown && above.iter().any(|t| t.id == open.id) {
            true => Reach::Strip,
            false => Reach::Notify,
        }
    }

    /// Open the top thread with a request below it (`wanted`), or the thread that asks.
    pub fn go(&mut self) {
        let Some((thread, id)) = self.wanted.take() else {
            return;
        };
        let Some(t) = self.thread(&thread) else {
            return;
        };
        let top = match self.off.contains(&t.project_id) {
            true => thread.clone(),
            false => Tree::new(&self.threads)
                .top(&thread)
                .map_or(thread.clone(), |t| t.id.clone()),
        };
        if !self.is_open(&top) {
            self.show(MessageTo::Thread(top.clone()));
        }
        self.reading = None;
        if top != thread {
            self.read_ask((thread, id), Instant::now());
        }
    }

    /// Bring a request up in the sheet, with what was said to it if that did not arrive.
    fn read_ask(&mut self, asked: Asked, now: Instant) {
        let kept = asked.1.as_ref().and_then(|id| self.unheard.remove(id));
        let mut open = Open::from(Reading::new(asked, now));
        if let Some((said, why)) = kept {
            let to = open.said.to.clone();
            if self.typed(&to).is_empty() {
                self.put(answer(to, &said));
            }
            open.read.why = why;
        }
        self.reading = Some(open);
    }

    /// What is filled in goes from `unsent` once its request is over, but not from the sheet.
    pub fn keep_said(&mut self) {
        if let Some(open) = &mut self.reading
            && let Some(id) = &open.read.id
            && let to = MessageTo::Answer(open.read.thread.clone(), id.clone())
            && let Some(u) = self.unsent.get(&to)
        {
            open.said = u.clone();
        }
    }

    /// All that the request of the sheet says, with the answers begun to it.
    fn sheet_ask(&self) -> Option<Ask> {
        let open = self.reading.as_ref()?;
        let a = open.read.ask.as_ref()?;
        let mut ask = self.ask(a);
        if ask.says.is_empty() && a.questions.is_empty() {
            ask.says.clone_from(&open.says);
        }
        if open.read.over.is_some() {
            ask.fill(answers_in(&open.said));
        }
        Some(ask)
    }

    /// A request that is on a card, in a chat that is here or in the sheet.
    pub fn asked_here(&self, id: &str) -> Option<&Approval> {
        let read = self.reading.iter().filter_map(|open| open.asks());
        let mut asks = self.logs.values().flat_map(|log| &log.asks).chain(read);
        asks.find(|a| a.approval_id.0 == id)
    }

    /// The card of a request is in a chat that is here, or in the sheet.
    pub fn has_card(&self, id: &ApprovalId) -> bool {
        let read = self.reading.as_ref().and_then(|open| open.read.id.as_ref());
        let mut asks = self.logs.values().flat_map(|log| &log.asks);
        read == Some(id) || asks.any(|a| a.approval_id == *id)
    }

    /// How long no request can be answered yet: what is under the finger now was not there before.
    pub fn rest(&self, now: Instant) -> Option<Duration> {
        let left = (self.moved? + QUIET).saturating_duration_since(now);
        (!left.is_zero()).then_some(left)
    }

    /// The sheet's request is answered: the next one comes up, if there is one.
    fn advance(&mut self, now: Instant) {
        let next = self.open_line().into_iter().next();
        self.reading = None;
        if let Some(asked) = next {
            self.read_ask(asked, now);
        }
    }

    /// An answer did not arrive: its request comes back as it was, where it can be seen. It does not
    /// take the place of another one that is read by now, which only says so. Where the open chat
    /// does not have it, what to say there.
    #[must_use]
    pub fn put_back(&mut self, asked: Asked, said: Vec<HalfAnswer>, why: &str) -> Option<String> {
        if let Some(id) = &asked.1 {
            self.answering.remove(id);
        }
        let who = self.thread(&asked.0).map_or(String::new(), name);
        let failed = format!("Your answer to \u{201c}{who}\u{201d} may not have arrived. {why}");
        if self.reach(&asked.0) != Reach::Strip {
            // Another chat is open by now.
            let kept = asked.1.map(|id| MessageTo::Answer(asked.0.clone(), id));
            // Else it is still on its card.
            let gone = kept.is_none_or(|to| self.typed(&to).is_empty());
            let typed: Vec<_> = said.into_iter().map(|h| h.typed).collect();
            let text = typed.join("\n");
            if gone && self.thread(&asked.0).is_some() && !text.trim().is_empty() {
                let to = MessageTo::Thread(asked.0);
                self.restore(Unsent {
                    text,
                    ..Unsent::nothing(to)
                });
            }
            return Some(failed);
        }
        if let Some(id) = &asked.1 {
            self.unheard.insert(id.clone(), (said, why.to_owned()));
        }
        match &mut self.reading {
            Some(open) if open.read.id != asked.1 => open.failed = failed,
            _ => self.read_ask(asked, Instant::now()),
        }
        None
    }
}

impl Inner {
    /// Get all that the request of the sheet says, if it is not here.
    pub fn read_sheet(&mut self) {
        if self.state.conn != Link::Online {
            return;
        }
        if let Some(open) = &mut self.state.reading
            && open.read.unread()
            && !std::mem::replace(&mut open.sent, true)
        {
            let thread = open.read.thread.clone();
            self.request(watch::open_asks(thread.clone()), Pending::Read(thread));
        }
    }

    /// The computer said what a thread asks, or why not.
    pub fn have_read(&mut self, thread: &ThreadId, reply: Reply) {
        let Some(open) = &mut self.state.reading else {
            return;
        };
        if open.read.thread != *thread {
            return;
        }
        match reply {
            Ok(Response::TimelinePage { timeline, .. }) => {
                let messages = timeline.messages.iter();
                let messages = messages.map(|m| (m.role, &*m.text));
                open.says = bunshn_client::asks::said(messages).unwrap_or_default();
                open.read.loaded(&timeline.approvals, Instant::now())
            }
            Err(e) if e.code == ErrorCode::NotFound => open.read.moot(),
            Err(e) => open.read.why = e.message,
            Ok(_) => open.read.why = "Unexpected answer".to_owned(),
        }
    }

    /// The connection is gone, and what the sheet shows may no longer be so.
    pub fn unread(&mut self) {
        self.state.keep_said();
        if let Some(open) = &mut self.state.reading {
            open.read.stale();
            open.sent = false;
        }
    }

    /// The request `id`, to be answered, if the user can have read it. Nothing asks for it any more
    /// on this phone.
    pub fn take_ask(&mut self, id: &ApprovalId) -> Option<(Approval, bool)> {
        let now = Instant::now();
        let its = |o: &&Open| o.read.id.as_ref() == Some(id);
        let sheet = self.state.reading.as_ref().filter(its);
        let whole = match sheet {
            Some(open) => Some(open.read.open(now)?.clone()),
            None => None,
        };
        if self.state.rest(now).is_some() {
            return None;
        }
        // What is kept of a chat does not say all that a yes would allow.
        let mut logs = self.state.logs.values_mut().filter(|log| !log.is_old(id));
        let kept = logs.find_map(|log| log.take_ask(id));
        let sheet = whole.is_some();
        let a = whole.or(kept)?;
        self.state.moved = Some(now);
        self.state.answering.insert(id.clone());
        if sheet {
            self.state.advance(now);
        }
        Some((a, sheet))
    }
}

impl Computer {
    /// Whether what the threads of a project ask shows in the threads above them.
    fn above(&self, project: &str) -> bool {
        !self.quiet.iter().any(|p| p == project)
    }
}

#[uniffi::export]
impl Core {
    /// What waits below the open thread, if anything does, but for the requests `seen`: all of
    /// their cards is on the screen.
    pub fn strip(&self, seen: Vec<String>) -> Option<Strip> {
        lock(&self.inner).state.strip(&seen)
    }

    /// The request that is read now, if the sheet is open.
    pub fn sheet(&self) -> Option<Sheet> {
        lock(&self.inner).state.sheet(Instant::now())
    }

    /// All that the request of the sheet says.
    pub fn sheet_ask(&self) -> Option<Ask> {
        lock(&self.inner).state.sheet_ask()
    }

    /// How long the request `id` waits: "4m", "" if that is not known.
    pub fn waits_for(&self, id: String) -> String {
        waited(&ApprovalId(id), now_ms()).unwrap_or_default()
    }

    /// Open the sheet with what waits longest below the open thread, or below its sub-thread
    /// `under`.
    pub fn show_ask(&self, under: Option<String>) {
        let mut me = lock(&self.inner);
        let line = match under {
            Some(id) => me.state.line(&ThreadId(id)),
            None => me.state.open_line(),
        };
        me.state.reading = None;
        if let Some(asked) = line.into_iter().next() {
            me.state.read_ask(asked, Instant::now());
        }
        me.read_sheet();
        drop(me);
        self.listener.changed();
    }

    /// Show the request after the one in the sheet, or the one before it.
    pub fn next_ask(&self, back: bool) {
        let mut me = lock(&self.inner);
        let Some(at) = me.state.sheet(Instant::now()).map(|s| s.at as usize) else {
            return;
        };
        let line = me.state.open_line();
        // One that is over has no place: the first that waits is next.
        let to = match (at, back) {
            (0, _) => Some(0),
            (at, true) => at.checked_sub(2),
            (at, false) => Some(at),
        };
        if let Some(asked) = to.and_then(|to| line.get(to)) {
            me.state.read_ask(asked.clone(), Instant::now());
            me.read_sheet();
        }
        drop(me);
        self.listener.changed();
    }

    /// Close the sheet: a long request does not stay in memory.
    pub fn close_ask(&self) {
        let mut me = lock(&self.inner);
        if me.state.reading.take().is_some() {
            me.state.moved = Some(Instant::now());
        }
        drop(me);
        self.listener.changed();
    }

    /// Milliseconds until a card can be answered: an answer, or the sheet, was in its place just now.
    pub fn rest(&self) -> u32 {
        let left = lock(&self.inner).state.rest(Instant::now());
        left.map_or(0, |left| left.as_millis() as u32 + 1)
    }

    /// A notification about the request `id` of a thread was tapped: open the top thread with it. The
    /// computer may have to send its list of threads first.
    pub fn open_ask(&self, thread_id: String, id: String) {
        let mut me = lock(&self.inner);
        let id = Some(ApprovalId(id)).filter(|id| !id.0.is_empty());
        me.state.wanted = Some((ThreadId(thread_id), id));
        if me.state.listed {
            me.state.go();
            me.error.clear();
            me.load(false);
            me.read_sheet();
        }
        drop(me);
        self.listener.changed();
    }

    /// How the user hears of what a thread asks while the app is on screen.
    pub fn reach(&self, thread_id: String) -> Reach {
        let me = lock(&self.inner);
        // The screen of a helper has no card and no strip.
        match me.state.helpers.shown() {
            true => Reach::Notify,
            false => me.state.reach(&ThreadId(thread_id)),
        }
    }

    /// Whether what the threads of a project ask shows in the threads above them.
    pub fn shows_above(&self, project_id: String) -> bool {
        let me = lock(&self.inner);
        let its = me.computers.get(&me.computer);
        its.is_none_or(|c| c.above(&project_id))
    }

    /// This phone keeps it, for the computer in use.
    pub fn show_above(&self, project_id: String, on: bool) {
        let mut me = lock(&self.inner);
        let computer = me.computer.clone();
        if me.computers.keep_quiet(&computer, &project_id, !on) {
            me.state.off = me.computers.quiet(&computer);
            me.save_computers(&self.dir);
        }
        drop(me);
        self.listener.changed();
    }

    /// "Laptop needs you" for the computers that are not on screen, "" if none does.
    pub fn others_need(&self) -> String {
        let me = lock(&self.inner);
        let asks = |c: &&Computer| {
            let its = me.watches.get(&crate::computers::id(&c.pairing));
            its.is_some_and(|w| w.state.threads.iter().any(asks::waits))
        };
        let mut need = me.computers.list.iter().filter(asks);
        let Some(first) = need.next() else {
            return String::new();
        };
        match need.count() {
            0 => format!("{} needs you", first.name),
            more => format!("{} and {more} more need you", first.name),
        }
    }
}
