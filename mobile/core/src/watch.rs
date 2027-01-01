//! What is worth a notification, and the computers the phone is paired with but does not show. Each
//! of those has a connection of its own that keeps only its list of threads and what they ask.

use std::{
    collections::HashMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use bunshn_client::{asks::Tree, words::permit, workers::works_below};
use bunshn_protocol::{
    Approval, ApprovalDecision, ApprovalId, Event, Question, Request, Response, Snapshot, Thread,
    ThreadId, ThreadStatus, Workspace,
};
use smol::channel::{Sender, bounded};

use crate::chat::{Ask, one_line, replaces, unsaid};
use crate::computers::id as id_of;
use crate::kept;
use crate::live::{Live, Mine};
use crate::log;
use crate::model::State;
use crate::net::{Net, NetMsg};
use crate::{Core, CoreError, Inner, Link, Listener, Pending, Reply, failed, lock, saved_token};

/// The longest wait between attempts to connect to a computer that is not on screen, in seconds:
/// one that is off, or out of reach, must not cost battery. Coming back to the app or to a network
/// tries at once.
pub(crate) const MOST: u64 = 600;
/// How long an answer from a notification may take. Android gives its receiver ten seconds.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 8 });

// A computer may say anything, and what the phone keeps of it for alerts must stay small. Of what
// is more, an alert says to open the app.
/// Asks kept of one thread, and the threads they are kept of.
const ASKS: usize = 8;
const THREADS: usize = 100;
/// Threads, and projects, kept of a computer that is not on screen.
const LIST: usize = 1000;
/// Bytes of an ask. A notification has room for far less.
const INPUT: usize = 4096;
/// Bytes of an id.
const ID: usize = 100;
/// Characters of a title, and of a text.
const TITLE: usize = 200;
const TEXT: usize = 600;
/// Characters of a name in a path.
const NAME: usize = 40;
/// Notifications that one computer may have up, and all of them. Android takes 50 of an app, and
/// the lasting one, those that head groups and `Place::More` count too.
const NOTES: usize = 8;
const ALL_NOTES: usize = 36;

const LOOK: &str = "Open the app to see what it asks";

/// A thread stopped and waits for the user, or its turn ended.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Alert {
    /// The id of the computer it is on.
    pub computer: String,
    /// Its name, "" if the phone knows no other.
    pub computer_name: String,
    pub thread_id: String,
    /// Which notification of the computer it is, for one that asks something. Each ask has its
    /// own, so that an answer never goes to what took the place of what was read.
    pub key: String,
    pub title: String,
    /// Where the thread is: its project and the threads above it, "" for a project's main thread.
    pub path: String,
    /// It asks something; otherwise its turn ended.
    pub needs_you: bool,
    pub ask: Option<AlertAsk>,
}

/// What is to change about the notifications of a computer.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Review {
    /// The keys of those that no longer hold.
    pub gone: Vec<String>,
    /// What to say now, once those are gone.
    pub alerts: Vec<Alert>,
    /// Something still waits that has no notification: the one for all such stays.
    pub more: bool,
}

/// What of a computer's asks (`Alert::key`) was announced: true with a notification of its own,
/// false if that is still to come, as there was no place (`Place::More`). It outlives the
/// connection, but not the app: what waits then without a notification is announced again.
pub type Told = HashMap<String, bool>;

/// What an agent asks, as far as a notification can show it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AlertAsk {
    /// For `Core::answer_alert`.
    pub id: String,
    pub text: String,
    /// While the notification is folded to one row. Android may have Allow under it then too, so
    /// it shows all that this allows or says that it does not.
    pub folded: String,
    /// It can be allowed from there: `text` says all that this allows, and has room.
    pub allow: bool,
    /// It can be denied from there. Questions are for the app.
    pub deny: bool,
}

/// Where a notification goes, so that no computer takes the room of the others.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Place {
    /// Beside the others.
    Beside,
    /// In the place of the computer's oldest one that says a turn ended.
    Instead,
    /// It has no place: one for all such says to open the app.
    More,
    Nowhere,
}

/// What came of something heard: a thread, and whether it asks something.
pub type News = Option<(ThreadId, bool)>;

/// Whether a thread that turns into `t`, one of `threads` as they are then, is worth an alert.
fn turned(state: &State, t: &Thread, threads: &[Thread]) -> News {
    let was = state
        .thread(&t.id)
        .map_or(ThreadStatus::Idle, |old| old.status);
    let needs_you = t.status == ThreadStatus::NeedsYou;
    // A sub-thread reports to its parent: only what it asks is for the user.
    // While some of them work, the next report starts another turn: the last one is told.
    let ended = || {
        let over = t.status == ThreadStatus::Idle && t.parent_id.is_none();
        over && !works_below(threads).contains_key(&t.id)
    };
    (was != t.status && (needs_you || ended())).then(|| (t.id.clone(), needs_you))
}

/// The start of `text`, at most `most` characters.
pub fn start(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// What a notification has room for. Without a width, for nothing.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Room {
    /// Of the screen, in dp.
    pub width: f32,
    /// How much larger than usual the phone's text is.
    pub scale: f32,
}

impl Room {
    /// The width of a character at the usual size of 14 sp, in dp, rather too much than too little:
    /// what does not fit must not be allowed.
    fn wide(c: char) -> f32 {
        match c {
            'W' | 'M' | 'm' | 'w' | '@' | '%' | '&' => 14.0,
            '\t' => 60.0,
            c if c.is_ascii_uppercase() => 11.0,
            c if c.is_ascii() => 9.0,
            _ => 18.0,
        }
    }

    /// The rows that a line takes, broken between words.
    fn rows(self, line: &str) -> usize {
        // Beside the text are the icon and the arrow. On a large screen a notification is no wider
        // than on a phone.
        let row = (self.width.min(411.0) - 120.0) / self.scale.max(1.0);
        if row < 90.0 {
            return usize::MAX;
        }
        let (mut rows, mut used) = (1, 0.0);
        for word in line.split_inclusive(' ') {
            let mut word: f32 = word.chars().map(Self::wide).sum();
            if used > 0.0 && used + word > row {
                rows += 1;
                used = 0.0;
            }
            while word > row {
                rows += 1;
                word -= row;
            }
            used += word;
        }
        rows
    }

    /// Whether all of `lines` shows in an unfolded notification.
    fn fits(self, lines: &[String]) -> bool {
        // Android cuts by the row at the usual size, and by height at a larger one, where the title
        // and the buttons take more of it.
        let most = match self.scale > 1.0 {
            true => ((7.0 / self.scale) as usize).saturating_sub(1),
            false => 7,
        };
        let rows = lines.iter().map(|l| self.rows(l));
        rows.fold(0, usize::saturating_add) <= most
    }
}

/// What a thread's agent waits for, as much of it as an alert needs.
#[derive(Debug, Default)]
pub struct Asks {
    /// The oldest first. One without any input was too large to keep.
    pub list: Vec<Approval>,
    /// There are more than those.
    more: bool,
}

impl Asks {
    fn of(all: &[Approval]) -> Self {
        let mut asks = Self::default();
        for a in all {
            let input = [&a.tool_name, &a.input_summary, &a.input_json];
            asks.keep(&a.thread_id, &a.approval_id, input, &a.questions);
        }
        // What cannot be kept at all is not asked for again and again.
        asks.more &= !asks.list.is_empty();
        asks
    }

    fn keep(&mut self, of: &ThreadId, id: &ApprovalId, input: [&String; 3], asks: &[Question]) {
        if self.list.len() >= ASKS || id.0.len() > ID {
            self.more = true;
            return;
        }
        let whole = input.iter().map(|s| s.len()).sum::<usize>() <= INPUT;
        let [tool_name, input_summary, input_json] =
            input.map(|s| if whole { s.clone() } else { String::new() });
        self.list.push(Approval {
            approval_id: id.clone(),
            thread_id: of.clone(),
            call_id: None,
            tool_name,
            input_summary,
            input_json,
            questions: Self::first(asks),
        });
    }

    /// They are answered in the app: an alert only shows what the first one asks.
    fn first(questions: &[Question]) -> Vec<Question> {
        let first = questions.first().map(|q| Question {
            header: String::new(),
            question: start(&q.question, TEXT),
            options: Vec::new(),
            multi_select: false,
            allow_other: true,
        });
        first.into_iter().collect()
    }

    pub fn ids(&self) -> impl Iterator<Item = &ApprovalId> {
        self.list.iter().map(|a| &a.approval_id)
    }

    /// Shortened: no card may allow it.
    pub fn get(&self, id: &ApprovalId) -> Option<&Approval> {
        self.list.iter().find(|a| a.approval_id == *id)
    }

    fn note(&mut self, e: &Event) {
        match e {
            Event::ApprovalRequested {
                thread_id,
                approval_id,
                tool_name,
                input_summary,
                input_json,
                ..
            } => {
                let input = [tool_name, input_summary, input_json];
                self.keep(thread_id, approval_id, input, &[]);
            }
            Event::QuestionAsked {
                approval_id,
                questions,
                ..
            } => {
                let its = |a: &&mut Approval| a.approval_id == *approval_id;
                if let Some(a) = self.list.iter_mut().find(its) {
                    a.questions = Self::first(questions);
                }
            }
            Event::ApprovalResolved { approval_id, .. } => {
                self.list.retain(|a| a.approval_id != *approval_id);
            }
            _ => {}
        }
    }
}

/// What a thread asks is not known here: the computer is to say.
#[derive(Debug)]
pub struct Unasked {
    /// Its alert waits for that.
    tell: bool,
    /// The request is out, on this connection.
    sent: bool,
}

/// A thread that waits for the user.
#[derive(Debug, PartialEq)]
pub struct Waits {
    thread: ThreadId,
    /// What it asks first; `None` if that could not be kept.
    ask: Option<ApprovalId>,
    /// False until the computer has said what it asks.
    known: bool,
}

/// `Alert::key`.
fn key(thread: &ThreadId, ask: Option<&ApprovalId>) -> String {
    format!("{}/{}", thread.0, ask.map_or("", |a| &a.0))
}

impl State {
    /// What a thread asks first: that is what its alert is about.
    pub fn first_ask(&self, id: &ThreadId) -> Option<&Approval> {
        self.asks.get(id)?.list.first()
    }

    /// What a thread that waits for the user wants, in a few words that say nothing of what it is about.
    pub fn asks_for(&self, id: &ThreadId) -> String {
        let Some(a) = self.first_ask(id) else {
            return "Needs you".to_owned();
        };
        if !a.questions.is_empty() {
            return "Asks a question".to_owned();
        }
        let glyph = permit(&a.tool_name, "", &a.input_json, &|id| id.to_owned()).glyph;
        let asks = match glyph {
            "terminal" => "Asks to run a command",
            "file-pen" => "Asks to change a file",
            "list-checks" => "Asks to go ahead with its plan",
            _ => "Asks for permission",
        };
        asks.to_owned()
    }

    fn needs_you(&self, id: &ThreadId) -> bool {
        self.thread(id)
            .is_some_and(|t| t.status == ThreadStatus::NeedsYou)
    }

    /// The threads that ask the user something, and what.
    pub fn waiting(&self) -> Vec<Waits> {
        let asks = self
            .threads
            .iter()
            .filter(|t| t.status == ThreadStatus::NeedsYou);
        let waits = |t: &Thread| Waits {
            thread: t.id.clone(),
            ask: self.first_ask(&t.id).map(|a| a.approval_id.clone()),
            known: !self.unasked.contains_key(&t.id),
        };
        asks.map(waits).collect()
    }

    /// Keep what the agents ask up to date with an event of the thread `id`.
    pub fn note_ask(&mut self, id: &ThreadId, e: &Event) {
        // What a turn still asked ended with it.
        if matches!(e, Event::TurnCompleted { .. }) {
            self.asks.remove(id);
            return;
        }
        if !self.asks.contains_key(id) {
            // Without a place for it, its alert says to open the app.
            if !matches!(e, Event::ApprovalRequested { .. }) {
                return;
            }
            if self.asks.len() >= THREADS {
                if self.thread(id).is_some() {
                    let (tell, sent) = (true, false);
                    self.unasked.insert(id.clone(), Unasked { tell, sent });
                }
                return;
            }
        }
        let asks = self.asks.entry(id.clone()).or_default();
        asks.note(e);
        if asks.list.is_empty() {
            // Those that were not kept are next.
            if asks.more {
                let (tell, sent) = (true, false);
                self.unasked.insert(id.clone(), Unasked { tell, sent });
            }
            self.asks.remove(id);
        }
    }

    /// Apply an event, and say what it is worth.
    pub fn hear(&mut self, e: Event) -> News {
        let news = match &e {
            Event::ThreadUpdated(t) => turned(self, t, &self.threads),
            _ => None,
        };
        let of = log::of(&e).cloned();
        let first = |s: &Self, id: &ThreadId| s.first_ask(id).map(|a| a.approval_id.clone());
        let before = of.as_ref().and_then(|id| first(self, id));
        self.apply_event(e);
        news.or_else(|| {
            // One question after the other: the alert is about the next.
            let id = of?;
            let next = first(self, &id)?;
            (self.needs_you(&id) && before != Some(next)).then_some((id, true))
        })
    }

    /// Take a whole list in the place of the events of a long time away, and say what is worth an
    /// alert. What waits already in the first one is for `Core::review`.
    pub fn take(&mut self, s: Snapshot) -> Vec<(ThreadId, bool)> {
        let known = self.listed && !self.threads.is_empty();
        let news = s.threads.iter().filter_map(|t| turned(self, t, &s.threads));
        let mut news: Vec<_> = if known { news.collect() } else { Vec::new() };
        self.apply_snapshot(s);
        self.listed = true;
        self.go();
        let waiting = self.waiting();
        self.asks
            .retain(|id, _| waiting.iter().any(|w| w.thread == *id));
        // The list does not say what they ask. What is new is told once that is here.
        let old = std::mem::take(&mut self.unasked);
        for Waits { thread, .. } in waiting {
            let new = news.iter().any(|(id, _)| *id == thread);
            let tell = new || old.get(&thread).is_some_and(|u| u.tell);
            self.unasked.insert(thread, Unasked { tell, sent: false });
        }
        news.retain(|(id, _)| !self.unasked.contains_key(id));
        news
    }

    /// A new connection: nothing is asked on it yet.
    pub fn ask_again(&mut self) {
        self.unasked.values_mut().for_each(|u| u.sent = false);
    }

    /// The threads whose asks are to be asked for now (`open_asks`): as many as there is room for,
    /// and the others when some are answered.
    pub fn take_unasked(&mut self) -> Vec<ThreadId> {
        let known = self.asks.keys().filter(|id| !self.unasked.contains_key(id));
        let taken = known.count() + self.unasked.values().filter(|u| u.sent).count();
        let left = self.unasked.iter_mut().filter(|(_, u)| !u.sent);
        let ask = |(id, u): (&ThreadId, &mut Unasked)| {
            u.sent = true;
            id.clone()
        };
        left.take(THREADS.saturating_sub(taken)).map(ask).collect()
    }

    /// The approvals a thread has open; `None` if the computer does not say.
    pub fn asked(&mut self, id: ThreadId, asks: Option<&[Approval]>) -> News {
        let tell = self.unasked.remove(&id).is_some_and(|u| u.tell);
        let first = |s: &Self| s.first_ask(&id).map(|a| a.approval_id.clone());
        let before = first(self);
        // It waits for something that is not known here: that is worth an alert too.
        let said = asks.is_some_and(|all| all.is_empty() || !Asks::of(all).list.is_empty());
        let unclear = !said && before.is_none();
        if let Some(asks) = asks.map(Asks::of) {
            match asks.list.is_empty() {
                true => drop(self.asks.remove(&id)),
                false => drop(self.asks.insert(id.clone(), asks)),
            }
        }
        let now = first(self);
        let moved = before.is_some() && now.is_some() && before != now;
        (self.needs_you(&id) && (tell || moved || unclear)).then_some((id, true))
    }

    /// Whether the notification `key` still says what is so. Without a list, nobody knows better.
    fn holds(&self, its: &str) -> bool {
        let same = |w: &Waits| match w.known {
            true => key(&w.thread, w.ask.as_ref()) == its,
            false => its.starts_with(&key(&w.thread, None)),
        };
        !self.listed || self.waiting().iter().any(same)
    }

    /// Keep no more than alerts need, of a computer that is not on screen. What waits for the user
    /// stays before what works, and that before what is over.
    fn trim(&mut self) {
        self.queued.clear();
        self.automations = Vec::new();
        self.threads.retain(|t| {
            let ids = [
                Some(&t.id.0),
                Some(&t.project_id.0),
                t.parent_id.as_ref().map(|p| &p.0),
            ];
            ids.into_iter().flatten().all(|id| id.len() <= ID)
        });
        if self.threads.len() > LIST {
            self.threads.sort_by_key(|t| {
                let last = match t.status {
                    ThreadStatus::NeedsYou => 0,
                    ThreadStatus::Working => 1,
                    ThreadStatus::Idle => 2,
                };
                (last, std::cmp::Reverse(t.updated_at))
            });
            self.threads.truncate(LIST);
        }
        for t in &mut self.threads {
            t.title = start(&t.title, TITLE);
            (t.model, t.branch, t.agent) = (None, None, None);
            (t.pr, t.tools) = (None, None);
            if let Workspace::Worktree { path, .. } | Workspace::Folder { path } = &t.workspace {
                let path = start(path, TEXT);
                t.workspace = Workspace::Folder { path };
            }
        }
        let threads = &self.threads;
        let here = |id: &ThreadId| threads.iter().any(|t| t.id == *id);
        self.unasked.retain(|id, _| here(id));
        self.goals.retain(|id, _| here(id));
        self.limits.retain(|id, _| here(id));
        // One without a main thread is "No project".
        self.projects
            .retain(|p| p.id.0.len() <= ID && p.default_thread_id.0.len() <= ID);
        self.projects.truncate(LIST);
        for p in &mut self.projects {
            p.path = start(&p.path, TEXT);
            p.name = start(&p.name, TITLE);
            (p.steering, p.folders) = Default::default();
        }
        self.projects.shrink_to_fit();
        self.threads.shrink_to_fit();
    }

    /// `Alert::path`. The title has its last name.
    fn way_to(&self, id: &ThreadId) -> String {
        let mut path = Tree::new(&self.threads).path(id, None, &self.projects);
        path.pop();
        let names: Vec<_> = path.iter().map(|n| start(n, NAME)).collect();
        names.join(" › ")
    }

    fn alert(&self, room: Room, (id, needs_you): (ThreadId, bool)) -> Option<Alert> {
        let t = self.thread(&id).filter(|_| id.0.len() <= ID)?;
        let first = self.first_ask(&id).filter(|_| needs_you);
        let ask = first.map(|a| {
            // A yes to a question says nothing.
            let deny = a.questions.is_empty();
            // `INPUT`.
            if a.input_json.is_empty() && deny {
                return AlertAsk {
                    id: a.approval_id.0.clone(),
                    text: LOOK.into(),
                    folded: LOOK.into(),
                    allow: false,
                    deny,
                };
            }
            let shown = Ask::new(a, &self.place(&id));
            // "Deny" would send the prompt: that is for the app, which says so.
            let settings = shown.settings;
            let title = Some(shown.title).filter(|t| !t.is_empty());
            let lines = shown.lines.into_iter().map(|l| l.text);
            let questions = shown.questions.into_iter().map(|q| q.text);
            let all: Vec<_> = title.into_iter().chain(lines).chain(questions).collect();
            // Nor one without the key it wants. Of several lines a folded notification makes one,
            // which may read as something else.
            // A folder or a file may have a line break in its name too.
            let one = one_line(a) && !all.iter().any(|l| l.contains('\n'));
            // Its card does not fit a notification.
            let beyond = crate::beyond::asks_beyond(&a.tool_name, &a.input_json);
            let clear = one && !unsaid(a) && !replaces(a) && !beyond;
            let allow = deny && !settings && shown.keys.is_empty() && clear && room.fits(&all);
            let all = all.join("\n");
            let row = start(&all.replace('\n', " ⏎ "), TEXT);
            // The screen breaks lines too, without a mark.
            let text = match one || !deny {
                true => start(&all, TEXT),
                false => start(&all.replace('\n', " ⏎\n"), TEXT),
            };
            let folded = match allow && room.rows(&row) > 1 {
                true => "Asks to do something: expand to read it".into(),
                false => row,
            };
            AlertAsk {
                id: a.approval_id.0.clone(),
                text,
                folded,
                allow,
                deny: deny && !settings,
            }
        });
        Some(Alert {
            computer: String::new(),
            computer_name: String::new(),
            thread_id: id.0.clone(),
            key: key(&id, first.map(|a| &a.approval_id)),
            title: start(&t.title, TITLE),
            path: self.way_to(&id),
            needs_you,
            ask,
        })
    }
}

/// Asks for what a thread has open.
pub fn open_asks(thread_id: ThreadId) -> Request {
    Request::GetTimelinePage {
        thread_id,
        before: None,
        limit: 1,
    }
}

/// What to tell the app once nothing is locked.
#[derive(Default)]
pub struct Tell {
    alerts: Vec<Alert>,
    waiting: bool,
}

impl Tell {
    /// After `state` has heard something. `before`: what waited until then. `always` says that it
    /// has changed, also if it has not.
    pub fn new(
        me: &Inner,
        state: &State,
        computer: &str,
        news: Vec<(ThreadId, bool)>,
        before: &[Waits],
        always: bool,
    ) -> Self {
        Tell {
            alerts: me.alerts(state, computer, news),
            waiting: always || state.waiting() != before,
        }
    }

    pub fn tell(self, listener: &Arc<dyn Listener>, computer: &str) {
        // First: what is out of date makes room.
        if self.waiting {
            listener.waiting(computer.to_owned());
        }
        for alert in self.alerts {
            listener.attention(alert);
        }
    }
}

pub enum Asked {
    /// See `State::asked`.
    Asks(ThreadId),
    /// See `Live::checked`.
    Live(Box<Mine>),
    Reply(Sender<Reply>),
}

/// The connection to a computer that is not on screen.
pub struct Watch {
    net: Net,
    /// Tells it from an earlier one to the same computer.
    no: u64,
    pub renewed: bool,
    /// How often in a row the computer said that it does not know this phone.
    refused: u32,
    pub state: State,
    pending: HashMap<u64, Asked>,
    /// What waits for a connection: dropped when there is one, which wakes it.
    pub until_online: Vec<Sender<()>>,
}

impl Watch {
    pub fn new(net: Net, no: u64) -> Self {
        Watch {
            net,
            no,
            renewed: false,
            refused: 0,
            state: State::default(),
            pending: HashMap::new(),
            until_online: Vec::new(),
        }
    }

    pub fn wake(&self) {
        self.net.wake();
    }

    pub fn request(&mut self, req: Request, what: Asked) {
        let id = self.net.send(req);
        self.pending.insert(id, what);
    }

    fn hear(&mut self, msg: NetMsg, live: &mut Live) -> Vec<(ThreadId, bool)> {
        if !matches!(msg, NetMsg::Offline(_)) {
            live.hears();
        }
        let lists = match &msg {
            NetMsg::Online(snapshot, _) => snapshot.is_some(),
            // The rest is about one thread, and none of it is kept but what it asks.
            NetMsg::Event(e) => log::of(e).is_none(),
            _ => false,
        };
        let news = match msg {
            NetMsg::Online(snapshot, _) => {
                self.state.conn = Link::Online;
                self.refused = 0;
                // None of its chats is on screen.
                self.net.send(Request::Follow {
                    threads: Vec::new(),
                    terminals: Vec::new(),
                });
                self.until_online.clear();
                self.state.ask_again();
                let news = match snapshot {
                    Some(s) => {
                        let news = self.state.take(s);
                        live.listed(&self.state);
                        news
                    }
                    None => Vec::new(),
                };
                for (page, mine) in live.unsure() {
                    self.request(page, Asked::Live(Box::new(mine)));
                }
                news
            }
            NetMsg::Offline(link) => {
                self.refused = match link {
                    Link::Unknown => self.refused + 1,
                    _ => 0,
                };
                self.state.conn = link;
                self.pending.clear();
                return Vec::new();
            }
            NetMsg::Event(e) => {
                live.note(&e, &self.state);
                self.state.hear(e).into_iter().collect()
            }
            NetMsg::Response(id, result) => match (self.pending.remove(&id), result) {
                (Some(Asked::Reply(tx)), result) => {
                    let _ = tx.try_send(result);
                    Vec::new()
                }
                (Some(Asked::Live(mine)), result) => {
                    let chat = match result {
                        Ok(Response::TimelinePage { timeline, .. }) => Some(timeline),
                        _ => None,
                    };
                    live.checked(*mine, chat, &self.state);
                    Vec::new()
                }
                (Some(Asked::Asks(id)), result) => {
                    let news = match &result {
                        Ok(Response::TimelinePage { timeline, .. }) => {
                            self.state.asked(id, Some(&timeline.approvals))
                        }
                        _ => self.state.asked(id, None),
                    };
                    news.into_iter().collect()
                }
                (None, _) => Vec::new(),
            },
            NetMsg::Version(version) => {
                self.state.version = version;
                Vec::new()
            }
            NetMsg::Ephemeral(_)
            | NetMsg::Paired(_)
            | NetMsg::PairFailed(_)
            | NetMsg::Progress(..) => Vec::new(),
        };
        if lists {
            self.state.trim();
        }
        for id in self.state.take_unasked() {
            self.request(open_asks(id.clone()), Asked::Asks(id));
        }
        news
    }
}

impl Inner {
    /// What a computer's news say.
    fn alerts(&self, state: &State, computer: &str, news: Vec<(ThreadId, bool)>) -> Vec<Alert> {
        let name = self.computers.get(computer).map(|c| c.name.clone());
        let name = name.filter(|_| self.computers.list.len() > 1);
        let whole = |a: Alert| Alert {
            computer: computer.to_owned(),
            computer_name: name.clone().unwrap_or_default(),
            ..a
        };
        let alerts = news.into_iter().filter_map(|n| state.alert(self.room, n));
        alerts.map(whole).collect()
    }

    /// The notifications that one computer may have up.
    fn notes(&self) -> usize {
        (ALL_NOTES / self.computers.list.len().max(1)).clamp(1, NOTES)
    }

    /// See `Core::review`.
    fn review(&self, computer: &str, up: Vec<String>, told: &mut Told) -> Review {
        let state = self.state_of(computer);
        // Until it has said what it asks, all stays.
        if state.is_some_and(|s| !s.listed) {
            let (gone, alerts, more) = (vec![], vec![], true);
            return Review { gone, alerts, more };
        }
        let waiting = state.map_or_else(Vec::new, State::waiting);
        let (up, gone): (Vec<_>, Vec<_>) =
            (up.into_iter()).partition(|key| state.is_some_and(|s| s.holds(key)));
        let of = |keys: &[String], w: &Waits| {
            let its = key(&w.thread, None);
            keys.iter().any(|k| k.starts_with(&its))
        };
        told.retain(|its, _| state.is_some_and(|s| s.holds(its)));
        told.extend(up.iter().map(|its| (its.clone(), true)));
        // One that has just been answered still waits for a moment, for nothing.
        let asks = |w: &&Waits| w.known && w.ask.is_some() && !of(&up, w);
        let (next, others): (Vec<_>, Vec<_>) =
            waiting.iter().filter(asks).partition(|w| of(&gone, w));
        let its = |w: &Waits| key(&w.thread, w.ask.as_ref());
        let free = self.notes().saturating_sub(up.len() + next.len());
        let mut others = (others.into_iter()).filter(|w| told.get(&its(w)) != Some(&true));
        let mut now: Vec<_> = next.into_iter().chain(others.by_ref().take(free)).collect();
        let left: Vec<_> = others.collect();
        // They have no place, and one of them says so for all: not one on screen, if there is
        // another, as the app says nothing about that.
        let new = left.iter().filter(|w| !told.contains_key(&its(w)));
        now.extend(new.min_by_key(|w| state.is_some_and(|s| s.on_screen(&w.thread))));
        told.extend(left.iter().map(|w| (its(w), false)));
        let done = now.iter().filter(|w| !left.contains(w));
        told.extend(done.map(|w| (its(w), true)));
        let more = waiting.iter().any(|w| told.get(&its(w)) != Some(&true));
        let news = now.into_iter().map(|w| (w.thread.clone(), true)).collect();
        let alerts = state.map_or_else(Vec::new, |s| self.alerts(s, computer, news));
        Review { gone, alerts, more }
    }

    /// The app is about to hear `tell`: `review` must not say it a second time.
    pub fn telling(&mut self, computer: &str, tell: &Tell) {
        let told = self.told.entry(computer.to_owned()).or_default();
        for alert in tell.alerts.iter().filter(|a| a.needs_you) {
            told.entry(alert.key.clone()).or_insert(false);
        }
    }

    /// What is known of a computer, on screen or not.
    pub fn state_of(&self, computer: &str) -> Option<&State> {
        match self.computer == computer && self.net.is_some() {
            true => Some(&self.state),
            false => self.watches.get(computer).map(|w| &w.state),
        }
    }

    /// A computer gave a new token to the connection that is `live`, or to one that was left since:
    /// that one's is kept too, unless the present connection has a newer one.
    pub fn new_token(&mut self, dir: &Path, computer: &str, token: String, live: bool) {
        let newer = self.computer == computer && self.renewed
            || self.watches.get(computer).is_some_and(|w| w.renewed);
        if (live || !newer) && self.computers.set_token(computer, token) {
            self.save_computers(dir);
            // The present one may have been refused with the token before: it tries this one.
            if !live {
                if self.computer == computer
                    && let Some(net) = &self.net
                {
                    net.wake();
                }
                if let Some(w) = self.watches.get(computer) {
                    w.wake();
                }
            }
        }
    }
}

/// Watch every computer but the one in use.
pub fn watch_others(
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    dir: &Path,
    me: &mut Inner,
) {
    let all = me.computers.list.iter().map(|c| &c.pairing);
    let others = all.map(|p| (id_of(p), p.clone()));
    let others: Vec<_> = others.filter(|(id, _)| *id != me.computer).collect();
    me.watches
        .retain(|id, _| others.iter().any(|(other, _)| other == id));
    for (id, pairing) in others {
        if me.watches.contains_key(&id) {
            continue;
        }
        me.watched += 1;
        let no = me.watched;
        let token = saved_token(inner, &id);
        let (inner, listener, dir) = (inner.clone(), listener.clone(), dir.to_owned());
        let computer = id.clone();
        let net = Net::start(pairing, token, me.down.clone(), MOST, 0, move |msg| {
            on_watch(&inner, &listener, &dir, no, &computer, msg)
        });
        me.watches.insert(id, Watch::new(net, no));
    }
}

/// Apply what the connection `no` to a computer that is not on screen says.
pub fn on_watch(
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    dir: &Path,
    no: u64,
    computer: &str,
    msg: NetMsg,
) {
    let (tell, moved, glance) = {
        let mut me = lock(inner);
        let live = me.watches.get(computer).is_some_and(|w| w.no == no);
        if let NetMsg::Paired(p) = msg {
            me.new_token(dir, computer, p.token.0, live);
            if let Some(w) = me.watches.get_mut(computer).filter(|_| live) {
                w.renewed = true;
            }
            return;
        }
        // Out while it is changed, so that the rest can be read.
        if !live {
            return;
        }
        let Some(mut w) = me.watches.remove(computer) else {
            return;
        };
        let (before, link) = (w.state.waiting(), w.state.conn.clone());
        let listed = matches!(msg, NetMsg::Online(Some(_), _));
        let news = w.hear(msg, me.live.entry(computer.to_owned()).or_default());
        let moved = w.state.conn != link;
        // Once may be a token that was swapped at this moment.
        if w.refused == 2 {
            kept::delete_chats(&mut me, dir, computer);
            if let Some(live) = me.live.get_mut(computer) {
                live.ends();
            }
        }
        me.kept_sweep();
        let tell = Tell::new(&me, &w.state, computer, news, &before, listed);
        me.telling(computer, &tell);
        me.watches.insert(computer.to_owned(), w);
        (tell, moved, me.new_glance(&|at| listener.offset(at)))
    };
    // The list of computers shows it.
    if moved {
        listener.changed();
    }
    if glance {
        listener.glance();
    }
    tell.tell(listener, computer);
}

#[uniffi::export]
impl Core {
    /// The width of the screen in dp and how much larger than usual the phone's text is: what a
    /// notification has room for. Until this is said, none can be allowed from there.
    pub fn notes_have(&self, width: f32, scale: f32) {
        let known = width.is_finite() && scale.is_finite();
        let room = Room { width, scale };
        lock(&self.inner).room = if known { room } else { Room::default() };
    }

    /// Of the notifications `keys` that a computer has up because it asks something (`Alert::key`),
    /// those that no longer hold.
    pub fn outdated(&self, computer: String, keys: Vec<String>) -> Vec<String> {
        let me = lock(&self.inner);
        let state = me.state_of(&computer);
        let holds = |key: &String| state.is_some_and(|s| s.holds(key));
        keys.into_iter().filter(|key| !holds(key)).collect()
    }

    /// What is to change about the notifications of a computer: `up` are the keys of those that ask
    /// something. For when `Listener::waiting` says so, and when the user has taken one away. What
    /// waits is announced once, whenever the phone hears of it.
    pub fn review(&self, computer: String, up: Vec<String>) -> Review {
        let mut me = lock(&self.inner);
        let mut told = me.told.remove(&computer).unwrap_or_default();
        let review = me.review(&computer, up, &mut told);
        if me.computers.get(&computer).is_some() {
            me.told.insert(computer, told);
        }
        review
    }

    /// Where one more notification goes, `Alert::key` of a computer that has so many up which
    /// ask something (`asking`) and which say a turn `ended`.
    pub fn place(
        &self,
        computer: String,
        key: String,
        asking: u32,
        ended: u32,
        needs_you: bool,
    ) -> Place {
        let mut me = lock(&self.inner);
        let place = match (asking + ended) as usize {
            up if up < me.notes() => Place::Beside,
            _ if ended > 0 => Place::Instead,
            _ if needs_you => Place::More,
            _ => Place::Nowhere,
        };
        if needs_you {
            // Without a place, `review` finds it one.
            let told = me.told.entry(computer).or_default();
            told.insert(key, place != Place::More);
        }
        place
    }

    /// Answer from a notification what an agent asks (`AlertAsk::id`), on whichever computer it is.
    /// The app may just have been started for it: this waits for the connection, but not for long.
    /// The error is whole sentences.
    pub async fn answer_alert(
        &self,
        computer: String,
        id: String,
        allow: bool,
    ) -> Result<(), CoreError> {
        let req = Request::AnswerApproval {
            approval_id: ApprovalId(id),
            decision: match allow {
                true => ApprovalDecision::AllowOnce,
                false => ApprovalDecision::Deny,
            },
            message: None,
        };
        let no = |why: &str| failed(format!("Not answered. {why}"));
        // Once it is on its way it may arrive, whatever comes back.
        let maybe = || failed("May not have been answered: your computer did not confirm it");
        let sent = AtomicBool::new(false);
        let answered = async {
            loop {
                let (tx, reply) = bounded(1);
                let (wake, online) = bounded::<()>(1);
                {
                    let mut me = lock(&self.inner);
                    let on = if me.computer == computer && me.net.is_some() {
                        let on = me.state.conn == Link::Online;
                        match on {
                            true => me.request(req.clone(), Pending::Reply(tx)),
                            false => me.until_online.push(wake),
                        }
                        on
                    } else if let Some(w) = me.watches.get_mut(&computer) {
                        let on = w.state.conn == Link::Online;
                        match on {
                            true => w.request(req.clone(), Asked::Reply(tx)),
                            false => w.until_online.push(wake),
                        }
                        on
                    } else {
                        return Err(no("This phone no longer knows that computer"));
                    };
                    sent.store(on, Ordering::Relaxed);
                }
                if sent.load(Ordering::Relaxed) {
                    // The sender is dropped when the connection goes.
                    let answer = reply.recv().await.map_err(|_| maybe())?;
                    return answer.map(drop).map_err(|e| no(&e.message));
                }
                let _ = online.recv().await;
            }
        };
        let late = async {
            smol::Timer::after(ANSWER).await;
            Err(match sent.load(Ordering::Relaxed) {
                true => maybe(),
                false => no("Your computer does not answer"),
            })
        };
        smol::future::or(answered, late).await
    }
}

#[cfg(test)]
mod tests {
    use ThreadStatus::{Idle, NeedsYou, Working};
    use bunshn_protocol::ThreadOrigin;

    use super::*;
    use crate::model::tests::{project, thread, tid};

    fn at(id: &str, parent: Option<&str>, status: ThreadStatus) -> Thread {
        Thread {
            status,
            parent_id: parent.map(tid),
            ..thread(id, "p", 1)
        }
    }

    fn list(threads: Vec<Thread>) -> Snapshot {
        Snapshot {
            projects: vec![project("p", "Shop")],
            threads,
            ..Default::default()
        }
    }

    /// The main thread works, and so do the sub-threads `a` and, below `a`, `deep`.
    fn busy() -> State {
        let mut s = State::default();
        s.take(list(vec![
            at("main", None, Working),
            at("a", Some("main"), Working),
            at("deep", Some("a"), Working),
        ]));
        s
    }

    fn turns(s: &mut State, t: Thread) -> News {
        s.hear(Event::ThreadUpdated(t))
    }

    #[test]
    fn the_end_of_a_turn_is_told_once_nothing_works_below() {
        let mut s = busy();
        // One of two is done, and its report starts a turn above.
        assert_eq!(turns(&mut s, at("a", Some("main"), Idle)), None);
        assert_eq!(turns(&mut s, at("main", None, Idle)), None);
        assert_eq!(turns(&mut s, at("main", None, Working)), None);
        assert_eq!(turns(&mut s, at("deep", Some("a"), Idle)), None);
        let told = Some((tid("main"), false));
        assert_eq!(turns(&mut s, at("main", None, Idle)), told);
    }

    #[test]
    fn a_question_is_told_at_once_and_holds_nothing_back() {
        let mut s = busy();
        let asks = |id| Some((tid(id), true));
        assert_eq!(turns(&mut s, at("a", Some("main"), NeedsYou)), asks("a"));
        assert_eq!(turns(&mut s, at("main", None, NeedsYou)), asks("main"));
        turns(&mut s, at("main", None, Working));
        turns(&mut s, at("deep", Some("a"), Idle));
        // Only one that waits for the user is left.
        let told = Some((tid("main"), false));
        assert_eq!(turns(&mut s, at("main", None, Idle)), told);
    }

    #[test]
    fn a_fork_or_a_side_chat_holds_nothing_back() {
        for origin in [ThreadOrigin::Fork, ThreadOrigin::Side] {
            let mut s = State::default();
            let origin = Some(origin);
            let beside = at("beside", Some("main"), Working);
            let beside = Thread { origin, ..beside };
            s.take(list(vec![at("main", None, Working), beside]));
            let told = Some((tid("main"), false));
            assert_eq!(turns(&mut s, at("main", None, Idle)), told);
        }
    }

    #[test]
    fn a_list_after_a_time_away_goes_by_what_works_now() {
        let mut s = busy();
        let still = vec![at("main", None, Idle), at("a", Some("main"), Working)];
        assert!(s.take(list(still)).is_empty());
        let mut s = busy();
        let done = vec![at("main", None, Idle), at("a", Some("main"), Idle)];
        assert_eq!(s.take(list(done)), [(tid("main"), false)]);
    }
}
