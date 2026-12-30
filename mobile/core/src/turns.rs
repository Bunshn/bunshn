//! The turns of the open chat, laid out by the rule that all Bunshn apps share
//! (`bunshn_client::turn`): here is what goes into it, and what the screen gets of it.

use std::collections::{HashMap, HashSet};

use bunshn_client::turn::{self as rule, Did, Event, Is, Kind, Layout, State as Goes, Turn};
use bunshn_protocol::{Approval, ThreadId, ThreadStatus};

use crate::chat::{Detail, Item, LinePart, Shown, changed};
use crate::log::{Answered, Log, Row, Stretch, step as step_of, turn_key};
use crate::places::Lead;
use crate::reports::{Newest, newest};
use crate::{Core, Inner, lock};

impl From<Detail> for rule::Detail {
    fn from(d: Detail) -> Self {
        match d {
            Detail::ShowAll => Self::ShowAll,
            Detail::Summarised => Self::Summarised,
            Detail::Minimal => Self::Minimal,
        }
    }
}

impl From<&rule::Part> for LinePart {
    fn from(p: &rule::Part) -> Self {
        LinePart {
            icon: p.icon.clone(),
            name: p.name.clone(),
            code: code(p.kind),
            more: p.more.clone(),
            plus: p.lines.plus(),
            minus: p.lines.minus(),
            bad: p.bad,
        }
    }
}

/// Whether the name of such a step is a file, a command or what was searched for, not words.
fn code(kind: Kind) -> bool {
    matches!(kind, Kind::Looked | Kind::Changed | Kind::Ran)
}

/// Something of a turn, for the rule and for the screen.
struct Piece<'a> {
    event: Event<'a>,
    is: What<'a>,
}

enum What<'a> {
    /// A row of the chat, drawn only if it shows.
    Row(usize),
    /// So many paragraphs into the reply that streams in.
    Live(usize, String),
    /// With its key.
    Card(String, Box<Item>),
    Ask(&'a Approval),
}

/// How the open chat stands: what all its turns have in common.
pub struct Chat<'a> {
    pub log: &'a Log,
    pub detail: Detail,
    /// Which part is shown, 0 for the end.
    pub part: u32,
    /// The server has later messages than these.
    pub cut: bool,
    pub idle: bool,
    /// The row that was gone to.
    pub sought: Option<usize>,
    /// For each row its number, and that of the row that comes next.
    pub numbers: Vec<i64>,
    pub reports: Newest,
    /// What the user opened and folded.
    pub folds: Option<&'a HashMap<String, bool>>,
    /// The chat of a helper of this thread: read only, and its turns are open.
    pub helper: Option<&'a ThreadId>,
}

impl<'a> Chat<'a> {
    /// What stays with the `n`-th row while others come in before and after it. Those of a part are
    /// others than those of the end.
    pub fn numbered(&self, n: i64) -> String {
        match self.part {
            0 => n.to_string(),
            part => format!("{part} {n}"),
        }
    }

    fn key(&self, is: &What) -> String {
        match is {
            What::Row(i) => self.numbered(self.numbers[*i]),
            What::Live(i, _) => self.numbered(self.numbers[self.log.rows.len()] + *i as i64),
            What::Card(key, _) => key.clone(),
            What::Ask(a) => format!("ask {}", a.approval_id.0),
        }
    }

    /// How a turn stands. `last`: none came after it.
    fn goes(&self, turn: &Stretch, last: bool) -> Goes<'a> {
        let log = self.log;
        if last && !self.cut && !self.idle {
            return Goes::Working;
        }
        let error = match last && self.part == 0 {
            true => log.failed.as_deref(),
            false => log.turn(turn.n).and_then(|t| log.error_of(t)),
        };
        Goes::Over { error }
    }
}

/// The key of a line that begins with the step `call` of the `n`-th turn. It outlives a reload, which
/// gives the rows other numbers; a harness may use a call's name again in another turn.
fn line_key(n: usize, call: &str) -> String {
    format!("line {n} {call}")
}

/// The key of a line that begins with something else: only this phone has that.
fn loose_key(row: &str) -> String {
    format!("line {row}")
}

/// What is open and folded in `log`, for when it is loaded again. What the server does not store is
/// gone then: a line that began with it begins with its first step.
pub fn reloaded(log: &mut Log) -> HashMap<String, bool> {
    let mut folds = std::mem::take(&mut log.folds);
    if folds.is_empty() {
        return folds;
    }
    let numbers = numbers(log);
    for turn in log.stretches() {
        for i in turn.rows.clone() {
            if !matches!(log.rows[i], Row::Thought(_) | Row::Answered(_)) {
                continue;
            }
            let Some(open) = folds.remove(&loose_key(&numbers[i].to_string())) else {
                continue;
            };
            let mut steps = log.rows[i..turn.rows.end].iter().filter_map(step_of);
            if let Some(s) = steps.next() {
                folds.entry(line_key(turn.n, &s.call_id)).or_insert(open);
            }
        }
    }
    folds
}

/// One for each row, and for the next. Cards have none: they move, and the others keep theirs.
pub fn numbers(log: &Log) -> Vec<i64> {
    let mut n = -log.prepended;
    let mut out = Vec::with_capacity(log.rows.len() + 1);
    for r in &log.rows {
        out.push(n);
        n += i64::from(!matches!(r, Row::Kid(_)));
    }
    out.push(n);
    out
}

/// The key of a card that says itself which it is.
fn card_key(item: &Item, turn: usize) -> Option<String> {
    Some(match item {
        Item::Workers { rows } => rows.first()?.key.clone(),
        Item::Beside { thread_id, .. } => format!("thread {thread_id}"),
        Item::Changed { turn_id, .. } => format!("changed {turn_id}"),
        Item::Place { spot, .. } => format!("place {turn} {spot:?}"),
        _ => return None,
    })
}

impl Inner {
    /// What a turn shows, without the message that began it.
    pub fn turn(&self, chat: &Chat, turn: &Stretch, last: bool) -> Vec<Shown> {
        let log = chat.log;
        let pieces = self.pieces(chat, turn, last);
        let events: Vec<Event> = pieces.iter().map(|p| p.event).collect();
        let info = log.turn(turn.n);
        let its = Turn {
            events: &events,
            state: chat.goes(turn, last),
            latest: last && !chat.cut,
            ms: info.and_then(|t| {
                let began = Some(t.started_at).filter(|at| *at > 0)?;
                t.finished_at.map(|end| end - began)
            }),
        };
        let opened = |key: &str| chat.folds.and_then(|f| f.get(key)).copied();
        let head = turn_key(turn.n);
        let detail = chat.detail.into();
        let by_itself = chat.helper.map(|_| true);
        let mut l = rule::lay_out(&its, detail, opened(&head).or(by_itself));
        // What a search found is on screen, unless the user has folded it since.
        let hides = |l: &Layout| {
            let sought =
                |i: usize| matches!(pieces[i].is, What::Row(at) if Some(at) == chat.sought);
            let mut hidden = l.items.iter().filter(|i| !l.open() && !i.stays);
            hidden.any(|i| matches!(i.is, Is::Text { event, .. } if sought(event)))
        };
        if opened(&head).is_none() && hides(&l) {
            l = rule::lay_out(&its, detail, Some(true));
        }
        let undone = info.is_some_and(|t| t.reverted);
        let mut out = Vec::new();
        let mut add = |key, item| {
            out.push(Shown {
                key,
                item,
                undone,
                said: None,
            });
        };
        let all = l.open();
        if let Some(h) = l.head {
            let item = Item::Turn {
                text: h.text,
                bad: h.bad,
                why: l.why.unwrap_or_default(),
                open: h.open,
                folds: h.folds,
            };
            add(head, item);
        }
        let mut under = false;
        // No two items may have one key, also if a harness uses a call's name twice.
        let mut calls = HashSet::new();
        for i in l.items {
            let shows = all || i.stays;
            match i.is {
                Is::Text { event, past } => {
                    under = shows;
                    let its = &pieces[event].is;
                    if let Some(item) = self.item_of(chat, its, past).filter(|_| shows) {
                        add(chat.key(its), item);
                    }
                }
                Is::Card { event, .. } => {
                    under = false;
                    let its = &pieces[event].is;
                    if let Some(item) = self.item_of(chat, its, false).filter(|_| shows) {
                        add(chat.key(its), item);
                    }
                }
                Is::Line(line) => {
                    let its = &pieces[line.id];
                    let key = match its.event {
                        Event::Step { call, .. } if calls.insert(call) => line_key(turn.n, call),
                        _ => loose_key(&chat.key(&its.is)),
                    };
                    let open = opened(&key).unwrap_or(line.open);
                    if shows {
                        let item = Item::Line {
                            parts: line.parts.iter().map(LinePart::from).collect(),
                            open,
                            under,
                        };
                        add(key, item);
                    }
                    under = false;
                    for r in line.rows.iter().filter(|_| shows && open) {
                        let its = &pieces[r.event].is;
                        add(chat.key(its), step(log, its, r));
                    }
                }
            }
        }
        out
    }

    /// What the user allowed of what runs in the open chat, "" if nothing.
    pub fn allowed_now(&self) -> String {
        let Some(log) = self.state.log() else {
            return String::new();
        };
        let said = |r: &Row| matches!(r, Row::Answered(a) if a.yes);
        let idle = idle(self.state.open_thread().map(|t| t.status));
        if idle || !log.rows[log.latest()..].iter().any(said) {
            return String::new();
        }
        let chat = Chat {
            log,
            detail: Detail::Minimal,
            part: 0,
            cut: false,
            idle,
            sought: None,
            numbers: numbers(log),
            reports: newest(log),
            folds: None,
            helper: None,
        };
        let turns = log.stretches();
        let Some(turn) = turns.last() else {
            return String::new();
        };
        let pieces = self.pieces(&chat, turn, true);
        let events: Vec<Event> = pieces.iter().map(|p| p.event).collect();
        let its = Turn {
            events: &events,
            state: Goes::Working,
            latest: true,
            ms: None,
        };
        let l = rule::lay_out(&its, chat.detail.into(), None);
        let names = l.allowed.iter().filter_map(|i| match pieces[*i].is {
            What::Row(at) => match &log.rows[at] {
                Row::Answered(a) => Some(&*a.words.target),
                _ => None,
            },
            _ => None,
        });
        names.collect::<Vec<_>>().join(", ")
    }

    /// What is in a turn, in order. What a card shows is there once.
    fn pieces<'a>(&self, chat: &Chat<'a>, turn: &Stretch, last: bool) -> Vec<Piece<'a>> {
        let log = chat.log;
        let state = &self.state;
        let rows = turn.rows.clone().map(|i| (i, &log.rows[i]));
        // The card of a question has the step that asked it.
        let asked = |call: &str| {
            let its = |r: &Row| matches!(r, Row::Answered(a) if !a.question.is_empty() && a.call_id.as_deref() == Some(call));
            log.rows[turn.rows.clone()].iter().any(its)
        };
        let mut out = Vec::new();
        let mut leads: Vec<&Lead> = Vec::new();
        for (i, row) in rows {
            let event = match row {
                Row::User(_) => continue,
                Row::Assistant(_) | Row::Diagram { .. } => Event::Text,
                Row::Steer(_) | Row::Note(_) | Row::PassedOn { .. } | Row::Memo(_) => Event::Aside,
                Row::Thought(t) => Event::Thought { ms: t.ms() },
                Row::Answered(a) => match a.question.is_empty() {
                    true => Event::Approval {
                        call: a.call_id.as_deref(),
                        did: a.words.did(),
                        allowed: Some(a.yes),
                    },
                    false => Event::Question { answered: true },
                },
                Row::Kid(id) if state.reported(id, log, &chat.reports) => continue,
                Row::Kid(_) => {
                    let Some(item) = state.item(row, log) else {
                        continue;
                    };
                    let event = match &item {
                        Item::Workers { .. } => Event::Worker { call: None },
                        _ => Event::Aside,
                    };
                    let key = card_key(&item, turn.n).unwrap_or_default();
                    let is = What::Card(key, Box::new(item));
                    out.push(Piece { event, is });
                    continue;
                }
                Row::Step(s) => {
                    leads.extend(s.lead.as_deref());
                    let open = last && !chat.idle && chat.part == 0;
                    let call = &*s.call_id;
                    if let Some(w) = state.step_worker(chat.helper, s, log, open, self.online()) {
                        let key = chat.numbered(chat.numbers[i]);
                        out.push(Piece {
                            event: Event::Worker { call: Some(call) },
                            is: What::Card(key, Box::new(Item::Workers { rows: vec![w] })),
                        });
                        continue;
                    }
                    if s.on_card || asked(call) {
                        continue;
                    }
                    Event::Step {
                        call,
                        did: s.words.did(),
                        ok: s.ok,
                        exit: s.exit,
                        ms: s.ms(),
                    }
                }
            };
            out.push(Piece {
                event,
                is: What::Row(i),
            });
        }
        // What streams in goes over the cards, where it stays once it is all there.
        if last {
            let live = log.live_rows().into_iter().enumerate();
            out.extend(live.map(|(i, text)| Piece {
                event: Event::Text,
                is: What::Live(i, text),
            }));
        }
        // The turn may go on behind a part.
        if !(last && chat.cut) {
            let info = log.turn(turn.n).map(|t| (turn.n, t));
            let mut cards = state.places(&leads, info, self.online());
            cards.extend(changed(log, turn.n));
            let card = |item| {
                let key = card_key(&item, turn.n).unwrap_or_default();
                Piece {
                    event: Event::Aside,
                    is: What::Card(key, Box::new(item)),
                }
            };
            out.extend(cards.into_iter().map(card));
        }
        if last {
            out.extend(log.asks.iter().map(|a| Piece {
                event: match a.questions.is_empty() {
                    true => Event::Approval {
                        call: a.call_id.as_deref(),
                        // Its card says what it is for.
                        did: NOTHING,
                        allowed: None,
                    },
                    false => Event::Question { answered: false },
                },
                is: What::Ask(a),
            }));
        }
        out
    }

    /// `past`: said along the way of a turn that is over.
    fn item_of(&self, chat: &Chat, is: &What, past: bool) -> Option<Item> {
        let mut item = match is {
            What::Row(i) => self.state.item(&chat.log.rows[*i], chat.log)?,
            What::Live(_, text) => Item::Assistant {
                text: text.clone(),
                images: Vec::new(),
                files: Vec::new(),
                past: false,
                live: true,
            },
            What::Card(_, item) => Item::clone(item),
            What::Ask(a) => Item::Asks {
                ask: self.state.ask_in(a, chat.log),
            },
        };
        if let Item::Assistant { past: its, .. } = &mut item {
            *its = past;
        }
        Some(item)
    }
}

const NOTHING: Did = Did {
    icon: "",
    verb: "",
    target: "",
    scope: None,
    added: 0,
    removed: 0,
};

/// A row of an opened line.
fn step(log: &Log, is: &What, r: &rule::Row) -> Item {
    let row = match is {
        What::Row(i) => log.rows.get(*i),
        _ => None,
    };
    let (id, text) = match row {
        Some(Row::Step(s)) => (s.call_id.clone(), String::new()),
        Some(Row::Thought(t)) => (String::new(), t.text.trim().to_owned()),
        _ => Default::default(),
    };
    Item::Step {
        id,
        text,
        icon: r.icon.clone(),
        name: r.name.clone(),
        code: code(r.kind),
        scope: r.scope.clone(),
        plus: r.lines.plus(),
        minus: r.lines.minus(),
        exit: r.exit.clone(),
        time: r.time.clone(),
        allowed: r.allowed,
        bad: r.how.bad(),
    }
}

/// The card of a question that was answered.
pub fn answer(a: &Answered) -> Option<Item> {
    (!a.question.is_empty()).then(|| Item::Answered {
        step: a.call_id.clone().unwrap_or_default(),
        question: a.question.clone(),
        yes: a.yes,
    })
}

#[uniffi::export]
impl Core {
    /// Open or fold a turn or a line of the open chat, by the key of its item.
    pub fn fold(&self, key: String, open: bool) {
        let mut me = lock(&self.inner);
        if open {
            me.opened_report(&key);
        }
        if !me.state.helpers.fold(&key, open)
            && let Some(id) = me.state.open_thread().map(|t| t.id.clone())
        {
            me.state
                .on_log(&id, |log, _| _ = log.folds.insert(key, open));
        }
        drop(me);
        self.listener.changed();
    }
}

/// A choice as the settings name it, and the line under it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct DetailWords {
    pub label: String,
    pub about: String,
}

#[uniffi::export]
pub fn detail_words(detail: Detail) -> DetailWords {
    let detail = rule::Detail::from(detail);
    DetailWords {
        label: detail.label().to_owned(),
        about: detail.about().to_owned(),
    }
}

/// Whether nothing works in a thread; so it is for one that is still to be made.
pub fn idle(status: Option<ThreadStatus>) -> bool {
    status.is_none_or(|s| s == ThreadStatus::Idle)
}
