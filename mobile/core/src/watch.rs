//! What is worth a notification, and the computers the phone is paired with but does not show. Each
//! of those has a connection of its own that keeps only its list of threads and what they ask.

use std::{collections::HashMap, path::Path, sync::Arc, sync::Mutex, time::Duration};

use bunshn_protocol::{
    Approval, ApprovalDecision, ApprovalId, Event, Request, Response, Snapshot, Thread, ThreadId,
    ThreadStatus,
};
use smol::channel::{Sender, bounded};

use crate::chat::Ask;
use crate::computers::id as id_of;
use crate::log;
use crate::model::State;
use crate::net::{Net, NetMsg};
use crate::{Core, CoreError, Inner, Link, Listener, Pending, Reply, failed, lock};

/// The longest wait between attempts to connect to a computer that is not on screen, in seconds:
/// one that is off, or out of reach, must not cost battery. Coming back to the app or to a network
/// tries at once.
const MOST: u64 = 600;
/// How long an answer from a notification may take. Android gives its receiver ten seconds.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 8 });

/// A thread stopped and waits for the user, or its turn ended.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Alert {
    /// The id of the computer it is on.
    pub computer: String,
    /// Its name, "" if the phone knows no other.
    pub computer_name: String,
    pub thread_id: String,
    pub title: String,
    /// It asks something; otherwise its turn ended.
    pub needs_you: bool,
    pub ask: Option<AlertAsk>,
}

/// What an agent asks, as far as a notification can show it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AlertAsk {
    /// For `Core::answer_alert`.
    pub id: String,
    pub text: String,
    /// While the notification is folded to one row. Android has Allow under it then too, so it
    /// shows all that this allows or says that it does not.
    pub folded: String,
    /// It can be allowed from there: `text` says all that this allows.
    pub allow: bool,
    /// It can be denied from there. Questions are for the app.
    pub deny: bool,
}

/// What came of something heard: a thread, and whether it asks something.
pub type News = Option<(ThreadId, bool)>;

/// Whether a thread that turns into `t` is worth an alert.
fn turned(state: &State, t: &Thread) -> News {
    let was = state
        .thread(&t.id)
        .map_or(ThreadStatus::Idle, |old| old.status);
    let needs_you = t.status == ThreadStatus::NeedsYou;
    // A sub-thread reports to its parent: only what it asks is for the user.
    let ended = t.status == ThreadStatus::Idle && t.parent_id.is_none();
    (was != t.status && (needs_you || ended)).then(|| (t.id.clone(), needs_you))
}

/// Whether a notification has room for all of `lines`: about what Android shows of a long one.
fn fits(lines: &[String], room: usize) -> bool {
    let rows = |l: &String| {
        // A character that is not Latin may be twice as wide.
        let wide: usize = l.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
        wide.div_ceil(36).max(1)
    };
    lines.iter().map(rows).sum::<usize>() <= room
}

impl State {
    /// What a thread asks first: that is what its alert is about.
    fn first_ask(&self, id: &ThreadId) -> Option<&Approval> {
        self.asks.get(id)?.first()
    }

    /// The threads that ask the user something.
    pub fn waiting(&self) -> Vec<ThreadId> {
        let asks = |t: &&Thread| t.status == ThreadStatus::NeedsYou;
        self.threads
            .iter()
            .filter(asks)
            .map(|t| t.id.clone())
            .collect()
    }

    /// Apply an event, and say what it is worth.
    pub fn hear(&mut self, e: Event) -> News {
        let news = match &e {
            Event::ThreadUpdated(t) => turned(self, t),
            _ => None,
        };
        let of = log::of(&e).cloned();
        let before = of.as_ref().and_then(|id| self.first_ask(id)).cloned();
        self.apply_event(e);
        news.or_else(|| {
            // One question after the other: the alert is about the next.
            let id = of?;
            let next = self.first_ask(&id)?;
            let asks = self.thread(&id)?.status == ThreadStatus::NeedsYou;
            (asks && before.as_ref() != Some(next)).then_some((id, true))
        })
    }

    /// Take a whole list in the place of the events of a long time away, and say what is worth an
    /// alert. The first one only says how things are.
    pub fn take(&mut self, s: Snapshot) -> Vec<(ThreadId, bool)> {
        let known = !self.threads.is_empty();
        let news = s.threads.iter().filter_map(|t| turned(self, t));
        let news = if known { news.collect() } else { Vec::new() };
        self.apply_snapshot(s);
        let waiting = self.waiting();
        self.asks.retain(|id, _| waiting.contains(id));
        news
    }

    /// The approvals a thread has open, which a list of threads does not say. `tell`: its alert is
    /// out already, without them.
    pub fn asked(&mut self, id: ThreadId, asks: Vec<Approval>, tell: bool) -> News {
        let before = self.first_ask(&id).cloned();
        self.asks.insert(id.clone(), asks);
        let now = self.first_ask(&id)?;
        let moved = before.is_some_and(|b| b.approval_id != now.approval_id);
        (tell || moved).then_some((id, true))
    }

    fn alert(&self, (id, needs_you): (ThreadId, bool)) -> Option<Alert> {
        let t = self.thread(&id)?;
        let ask = self.first_ask(&id).filter(|_| needs_you);
        let ask = ask.map(|a| {
            let shown = Ask::new(a, &self.place(&id));
            let title = Some(shown.title).filter(|t| !t.is_empty());
            let lines = shown.lines.into_iter().map(|l| l.text);
            let questions = shown.questions.into_iter().map(|q| q.text);
            let all: Vec<_> = title.into_iter().chain(lines).chain(questions).collect();
            // A yes to a question, or without the key it wants, says nothing.
            let deny = a.questions.is_empty();
            let allow = deny && fits(&all, 7) && shown.keys.is_empty();
            let text = all.join("\n");
            let text = match text.char_indices().nth(600) {
                Some((end, _)) => format!("{}…", &text[..end]),
                None => text,
            };
            let row = text.replace('\n', " ");
            let folded = match allow && !fits(std::slice::from_ref(&row), 1) {
                true => "Asks to do something: expand to read it".into(),
                false => row,
            };
            AlertAsk {
                id: a.approval_id.0.clone(),
                allow,
                folded,
                deny,
                text,
            }
        });
        Some(Alert {
            computer: String::new(),
            computer_name: String::new(),
            thread_id: id.0.clone(),
            title: t.title.clone(),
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
    waiting: Option<Vec<String>>,
}

impl Tell {
    /// After `state` has heard something. `before`: the threads that asked something until then.
    /// `always` says which ask now, also if none has changed.
    pub fn new(
        me: &Inner,
        state: &State,
        computer: &str,
        news: Vec<(ThreadId, bool)>,
        before: &[ThreadId],
        always: bool,
    ) -> Self {
        let name = me.computers.get(computer).map(|c| c.name.clone());
        let name = name.filter(|_| me.computers.list.len() > 1);
        let whole = |a: Alert| Alert {
            computer: computer.to_owned(),
            computer_name: name.clone().unwrap_or_default(),
            ..a
        };
        let alerts = news.into_iter().filter_map(|n| state.alert(n));
        let now = state.waiting();
        Tell {
            alerts: alerts.map(whole).collect(),
            waiting: (always || now != before).then(|| now.into_iter().map(|id| id.0).collect()),
        }
    }

    pub fn tell(self, listener: &Arc<dyn Listener>, computer: &str) {
        // First: a turn that has ended puts its own notification in that one's place.
        if let Some(threads) = self.waiting {
            listener.waiting(computer.to_owned(), threads);
        }
        for alert in self.alerts {
            listener.attention(alert);
        }
    }
}

enum Asked {
    /// See `State::asked`.
    Asks(ThreadId, bool),
    Reply(Sender<Reply>),
}

/// The connection to a computer that is not on screen.
pub struct Watch {
    net: Net,
    /// Tells it from an earlier one to the same computer.
    no: u64,
    pub renewed: bool,
    state: State,
    pending: HashMap<u64, Asked>,
    /// What waits for a connection: dropped when there is one, which wakes it.
    until_online: Vec<Sender<()>>,
}

impl Watch {
    pub fn new(net: Net, no: u64) -> Self {
        Watch {
            net,
            no,
            renewed: false,
            state: State::default(),
            pending: HashMap::new(),
            until_online: Vec::new(),
        }
    }

    pub fn wake(&self) {
        self.net.wake();
    }

    fn request(&mut self, req: Request, what: Asked) {
        let id = self.net.send(req);
        self.pending.insert(id, what);
    }

    fn hear(&mut self, msg: NetMsg) -> Vec<(ThreadId, bool)> {
        match msg {
            NetMsg::Online(snapshot, _) => {
                self.state.conn = Link::Online;
                self.until_online.clear();
                let Some(s) = snapshot else {
                    return Vec::new();
                };
                let news = self.state.take(s);
                for id in self.state.waiting() {
                    let tell = news.iter().any(|(new, _)| *new == id);
                    self.request(open_asks(id.clone()), Asked::Asks(id, tell));
                }
                news
            }
            NetMsg::Offline(link) => {
                self.state.conn = link;
                self.pending.clear();
                Vec::new()
            }
            NetMsg::Event(e) => self.state.hear(e).into_iter().collect(),
            NetMsg::Response(id, result) => match (self.pending.remove(&id), result) {
                (Some(Asked::Reply(tx)), result) => {
                    let _ = tx.try_send(result);
                    Vec::new()
                }
                (Some(Asked::Asks(id, tell)), Ok(Response::TimelinePage { timeline, .. })) => {
                    let news = self.state.asked(id, timeline.approvals, tell);
                    news.into_iter().collect()
                }
                _ => Vec::new(),
            },
            NetMsg::Ephemeral(_) | NetMsg::Paired(_) | NetMsg::PairFailed(_) => Vec::new(),
        }
    }
}

impl Inner {
    /// A computer gave a new token to the connection that is `live`, or to one that was left since:
    /// that one's is kept too, unless the present connection has a newer one.
    pub fn new_token(&mut self, dir: &Path, computer: &str, token: String, live: bool) {
        let newer = self.computer == computer && self.renewed
            || self.watches.get(computer).is_some_and(|w| w.renewed);
        if (live || !newer) && self.computers.set_token(computer, token) {
            self.save_computers(dir);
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
        let (inner, listener, dir) = (inner.clone(), listener.clone(), dir.to_owned());
        let computer = id.clone();
        let net = Net::start(pairing, me.down.clone(), MOST, move |msg| {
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
    let tell = {
        let mut me = lock(inner);
        let live = me.watches.get(computer).is_some_and(|w| w.no == no);
        if let NetMsg::Paired(p) = msg {
            me.new_token(dir, computer, p.token, live);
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
        let before = w.state.waiting();
        let listed = matches!(msg, NetMsg::Online(Some(_), _));
        let news = w.hear(msg);
        let tell = Tell::new(&me, &w.state, computer, news, &before, listed);
        me.watches.insert(computer.to_owned(), w);
        tell
    };
    tell.tell(listener, computer);
}

#[uniffi::export]
impl Core {
    /// Answer from a notification what an agent asks (`AlertAsk::id`), on whichever computer it is.
    /// The app may just have been started for it: this waits for the connection, but not for long.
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
        let answered = async {
            loop {
                let (tx, reply) = bounded(1);
                let (wake, online) = bounded::<()>(1);
                let asked = {
                    let mut me = lock(&self.inner);
                    if me.computer == computer && me.net.is_some() {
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
                        return Err(failed("This phone no longer knows that computer"));
                    }
                };
                if asked {
                    // The sender is dropped when the connection goes.
                    let answer = reply.recv().await;
                    let answer = answer.map_err(|_| failed("Connection lost"))?;
                    return answer.map(drop).map_err(CoreError::from);
                }
                let _ = online.recv().await;
            }
        };
        let late = async {
            smol::Timer::after(ANSWER).await;
            Err(failed("Your computer does not answer"))
        };
        smol::future::or(answered, late).await
    }
}
