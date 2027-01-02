//! One thread's chat as it grows: messages, steps, sub-threads and what the agent asks. The open
//! thread and each of its sub-threads have one. By the rules of the desktop's chat
//! (`bunshn-desktop` `timeline.rs` and `subthread.rs`): keep the two the same.

use std::collections::{HashMap, HashSet};
use std::ops::Range;

use bunshn_client::find::{self, Term};
use bunshn_client::reports::passed_line;
use bunshn_client::turn::Did;
use bunshn_client::words::{
    Described, RUN_SCRIPT, UNFINISHED, describe, error_text, exit_code, is_report, looked_up,
    one_line, own_tool,
};
use bunshn_protocol::{
    Approval, ApprovalDecision, ApprovalId, CONTEXT_CLEARED, Event, Message, NOTE, NoteCard,
    PassedOn, PlanEntry, PlanStatus, Project, Role, STEERED, Thread, ThreadId, Timeline, ToolCall,
    TurnId, TurnInfo, Usage, Workspace,
};
use serde::{Deserialize, Serialize};

use crate::model::{DiagramKind, blocks, diagram};
use crate::now_ms;
use crate::places::Lead;

#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    User(String),
    /// Of the user too, for a turn that ran already: it began none.
    Steer(String),
    Assistant(String),
    /// A closed Mermaid or SVG fence of a finished reply; `State::diagrams` has the image.
    Diagram {
        kind: DiagramKind,
        src: String,
    },
    /// A server note.
    Note(String),
    /// The main agent gave a sub-thread an answer for the user.
    PassedOn {
        to: ThreadId,
        line: String,
    },
    /// What an agent did with a note of the memory: `Log::memos` has its card.
    Memo(i64),
    Step(Step),
    /// A sub-thread, where its latest turn began.
    Kid(ThreadId),
    /// A stretch of reasoning. The server does not store it: it is gone when the chat is loaded
    /// again.
    Thought(Thought),
    /// The user's word on what the agent asked. The server does not store it either.
    Answered(Answered),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Answered {
    /// The step it is about, if the harness said.
    pub call_id: Option<String>,
    /// What a permission is for.
    pub words: Words,
    /// The first of the agent's questions, "" for a permission.
    pub question: String,
    pub yes: bool,
}

/// What a step does, as [`describe`] has it.
#[derive(Debug, Clone, PartialEq)]
pub struct Words {
    /// The name of the icon for its kind, as the desktop has it.
    pub icon: &'static str,
    /// "Ran", and "Running" while it runs.
    verbs: [&'static str; 2],
    pub target: String,
    /// Where it searched.
    scope: Option<String>,
    added: usize,
    removed: usize,
}

impl From<Described> for Words {
    fn from(d: Described) -> Self {
        Self {
            icon: d.icon,
            verbs: [d.verb, d.verb_run],
            target: d.target,
            scope: d.scope,
            added: d.added,
            removed: d.removed,
        }
    }
}

impl Words {
    pub fn did(&self) -> Did<'_> {
        Did {
            icon: self.icon,
            verb: self.verbs[0],
            target: &self.target,
            scope: self.scope.as_deref(),
            added: self.added,
            removed: self.removed,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Thought {
    pub text: String,
    started: i64,
    /// Set when a text, a step or the end of the turn follows it.
    ended: Option<i64>,
}

impl Thought {
    /// How long it took, `None` while it goes on.
    pub fn ms(&self) -> Option<i64> {
        self.ended.map(|end| (end - self.started).max(0))
    }
}

/// Something the agent did with a tool.
#[derive(Debug, Clone, PartialEq)]
pub struct Step {
    pub call_id: String,
    pub name: String,
    pub summary: String,
    /// JSON.
    pub input: String,
    /// The start of what came back.
    pub output: String,
    /// Unix milliseconds; 0 if not known.
    pub started_at: i64,
    pub finished_at: Option<i64>,
    pub words: Words,
    /// `None` while running.
    pub ok: Option<bool>,
    /// What a command that failed ended with.
    pub exit: Option<i32>,
    /// A sub-thread's card or the plan shows what it does.
    pub on_card: bool,
    /// Where it leads, once it has ended well.
    pub lead: Option<Box<Lead>>,
}

impl Step {
    pub fn new(
        call_id: &str,
        name: &str,
        summary: &str,
        input: &str,
        started_at: i64,
        at: &Place,
    ) -> Self {
        let d = describe(name, summary, input, at.root(), &|id| at.label(id));
        Step {
            call_id: call_id.to_owned(),
            name: name.to_owned(),
            summary: summary.to_owned(),
            input: input.to_owned(),
            output: String::new(),
            started_at,
            finished_at: None,
            words: d.into(),
            ok: None,
            exit: None,
            on_card: match own_tool(name) {
                // About to be a card.
                Some("spawn_thread") => true,
                Some("wait_thread") => at.names_kid(input),
                // The line of the script says what it does.
                Some(RUN_SCRIPT) => true,
                _ => name.eq_ignore_ascii_case("todowrite"),
            },
            lead: None,
        }
    }

    pub fn finish(&mut self, ok: bool, output: &str, finished_at: i64, at: &Place) {
        let look = |id: &str| at.label(id);
        let agent = |_: &str| String::new();
        let looked = looked_up(&self.name, &self.input, Some(output), &look, &agent);
        if let Some(looked) = looked.filter(|_| ok) {
            self.words.target = looked.target;
            if looked.other.is_some() {
                self.words.target += " (other thread)";
            }
        }
        let lead = Lead::new(&self.name, &self.input, output, at.root());
        self.lead = lead.filter(|_| ok).map(Box::new);
        self.ok = Some(ok);
        self.exit = (!ok).then(|| exit_code(output)).flatten();
        self.output = output.to_owned();
        self.finished_at = Some(finished_at);
        // Starting a sub-thread returns its id.
        let started = own_tool(&self.name) == Some("spawn_thread");
        self.on_card &= ok && (!started || at.names_kid(output));
    }

    pub fn verb(&self) -> &'static str {
        self.words.verbs[usize::from(self.ok.is_none())]
    }

    fn words(&self) -> String {
        format!("{} {}", self.verb(), self.words.target)
    }

    /// How long it took, if that is known.
    pub fn ms(&self) -> Option<i64> {
        let began = Some(self.started_at).filter(|at| *at > 0)?;
        self.finished_at.map(|end| (end - began).max(0))
    }
}

/// What the line of a step takes from its changes and its output.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Numbers {
    added: usize,
    removed: usize,
    exit: Option<i32>,
}

impl Numbers {
    /// `None` if it has none.
    pub fn of(c: &ToolCall) -> Option<Self> {
        let d = describe(&c.name, &c.input_summary, &c.input_json, "", &str::to_owned);
        let output = c.output_excerpt.as_deref().filter(|_| c.ok == Some(false));
        let its = Self {
            added: d.added,
            removed: d.removed,
            exit: output.and_then(exit_code),
        };
        (its != Self::default()).then_some(its)
    }
}

/// A thread among the others.
pub struct Place<'a> {
    pub id: &'a ThreadId,
    pub projects: &'a [Project],
    pub threads: &'a [Thread],
}

impl<'a> Place<'a> {
    fn thread(&self, id: &str) -> Option<&'a Thread> {
        self.threads.iter().find(|t| t.id.0 == id)
    }

    /// Its sub-threads, oldest first.
    pub fn kids(&self) -> Vec<&'a Thread> {
        let its = |t: &&Thread| t.parent_id.as_ref() == Some(self.id);
        let mut kids: Vec<_> = self.threads.iter().filter(its).collect();
        kids.sort_by_key(|t| t.created_at);
        kids
    }

    fn names_kid(&self, text: &str) -> bool {
        self.kids().iter().any(|k| text.contains(&k.id.0))
    }

    /// The folder its agent works in: its own, else the project's.
    pub fn root(&self) -> &'a str {
        let Some(t) = self.thread(&self.id.0) else {
            return "";
        };
        match &t.workspace {
            Workspace::Worktree { path, .. } | Workspace::Folder { path } => path,
            Workspace::Main => {
                let project = self.projects.iter().find(|p| p.id == t.project_id);
                project.map_or("", |p| &p.path)
            }
        }
    }

    /// The name of its project.
    pub fn project(&self) -> Option<&'a str> {
        let t = self.thread(&self.id.0)?;
        let its = self.projects.iter().find(|p| p.id == t.project_id)?;
        Some(&its.name)
    }

    /// What another thread is called: its title, or the start of its id when it is not known.
    pub fn label(&self, id: &str) -> String {
        match self.thread(id) {
            Some(t) => format!("\u{201c}{}\u{201d}", t.title),
            None => id.chars().take(8).collect(),
        }
    }
}

/// Later than all that the server has dated.
const LIVE: i64 = i64::MAX;

#[derive(Default)]
pub struct Log {
    pub rows: Vec<Row>,
    /// A helper's ([`Log::helper`]): its words name no files.
    pub of_helper: bool,
    /// For each of `rows`, when it was by the server's clock, to put the cards among them; [`LIVE`]
    /// for what was heard here, also for those not yet listed at the end. With the id of the message
    /// it is of, 0 if it is of none or that is not known.
    times: Vec<(i64, i64)>,
    /// The first message of `rows`, when the server has earlier ones.
    pub earlier: Option<i64>,
    /// How many `rows` came in front of those the chat opened with.
    pub prepended: i64,
    /// How many messages of the user are before `rows`.
    pub users_before: usize,
    /// The turns, oldest first. The n-th message of the user began the n-th.
    pub turns: Vec<TurnInfo>,
    /// Assistant text still streaming: provider message id and the text so far.
    pub live: Option<(String, String)>,
    /// What the agent waits for, the newest last.
    pub asks: Vec<Approval>,
    /// What was answered here, until the computer says so too.
    answered: Vec<Approval>,
    /// What the user opened (`true`) and folded, by its key on the screen.
    /// A turn is forgotten when it ends: it folds then.
    pub folds: HashMap<String, bool>,
    /// The cards about notes that `rows` name.
    pub memos: Vec<NoteCard>,
    /// The tasks the agent tracks.
    plan: Vec<PlanEntry>,
    /// Why the last turn did not end well.
    pub failed: Option<String>,
    /// Why each turn that was seen to fail did: the server keeps only that it did.
    errors: HashMap<TurnId, String>,
    /// The last reply of the latest turn.
    reply: String,
    /// When the user last wrote, Unix milliseconds; 0 if that is not known.
    pub since: i64,
    /// All that was heard of the thread is in here. Not before its page has come.
    pub current: bool,
    /// From what this phone keeps (`kept`): text only.
    pub kept: bool,
    /// Its last reply is enough or asked for (`Load::Reply`): to be opened it needs its page.
    pub brief: bool,
    /// `rows` are the last reply only.
    pub short: bool,
    /// Those of `asks` that come from there: they do not say all that a yes would allow.
    old_asks: HashSet<ApprovalId>,
    /// When it was last up to date, if that is not when the phone was; Unix milliseconds, else 0.
    pub saved: i64,
}

impl Log {
    /// A thread that starts with this message.
    pub fn starting(text: String) -> Self {
        Log {
            rows: vec![Row::User(text)],
            since: now_ms(),
            ..Default::default()
        }
    }

    /// The newest page of the thread. `more`: the server has earlier messages, `users_before` of
    /// them the user's.
    pub fn load(&mut self, t: Timeline, more: bool, users_before: u32, at: &Place) {
        let begins = |m: &&Message| m.role == Role::User && !steers(m.message_id.as_deref());
        let asked = t.messages.iter().rev().find(begins);
        let mut turn = t.messages.iter().rev().take_while(|m| m.role != Role::User);
        let reply = turn.find(|m| m.role == Role::Assistant);
        let kids: Vec<_> = at.kids().into_iter().map(|k| (k.created_at, k)).collect();
        let (times, rows) = rows(&t, &kids, at).into_iter().unzip();
        let folds = crate::turns::reloaded(self);
        *self = Log {
            rows,
            times,
            earlier: first(&t, more),
            since: asked.map_or(0, |m| m.created_at),
            reply: reply.map_or(String::new(), |m| m.text.clone()),
            asks: t.approvals,
            memos: t.notes,
            plan: t.plan.unwrap_or_default(),
            users_before: users_before as usize,
            failed: self.failed.take(),
            errors: std::mem::take(&mut self.errors),
            folds,
            turns: std::mem::take(&mut self.turns),
            current: true,
            ..Default::default()
        };
    }

    /// The last reply, for its card. It does not take the place of more.
    pub fn load_reply(&mut self, t: Timeline, more: bool, users_before: u32, at: &Place) {
        if self.rows.is_empty() || self.short {
            self.load(t, more, users_before, at);
            self.short = true;
        } else if let Some(m) = t.messages.last() {
            self.reply.clone_from(&m.text);
            self.current = true;
        }
        self.brief = true;
    }

    /// Its rows are to be read again; what the computer does not say stays.
    pub fn unload(&mut self) {
        *self = Log {
            failed: self.failed.take(),
            errors: std::mem::take(&mut self.errors),
            turns: std::mem::take(&mut self.turns),
            ..Default::default()
        };
    }

    /// What was loaded is what this phone keeps.
    pub fn keep(&mut self) {
        self.kept = true;
        self.old_asks = self.asks.iter().map(|a| a.approval_id.clone()).collect();
    }

    /// Whether a request can only be read. One that comes while a kept chat is open is whole.
    pub fn is_old(&self, ask: &ApprovalId) -> bool {
        self.old_asks.contains(ask)
    }

    /// The page before the first message.
    pub fn prepend(&mut self, t: &Timeline, more: bool, users_before: u32, at: &Place) {
        self.memos.extend(t.notes.iter().cloned());
        // Sub-threads older than that message are at the top until their place is there.
        self.times.resize(self.rows.len(), (LIVE, 0));
        let top = self.rows.iter().take_while(|r| matches!(r, Row::Kid(_)));
        let top = top.count();
        let old = self.times.drain(..top).zip(self.rows.drain(..top));
        let kid = |(time, row): ((i64, i64), Row)| match row {
            Row::Kid(id) => at.thread(&id.0).map(|k| (time.0, k)),
            _ => None,
        };
        let kids: Vec<_> = old.filter_map(kid).collect();
        let (times, rows): (Vec<_>, Vec<_>) = rows(t, &kids, at).into_iter().unzip();
        // Cards have no number: they move.
        let numbered = rows.iter().filter(|r| !matches!(r, Row::Kid(_)));
        self.prepended += numbered.count() as i64;
        self.times.splice(0..0, times);
        self.rows.splice(0..0, rows);
        self.earlier = first(t, more);
        self.users_before = users_before as usize;
    }

    /// Some messages from the middle of the thread. `end`: the last of them is the newest.
    pub fn part(t: &Timeline, more: bool, users_before: u32, end: bool, at: &Place) -> Self {
        let mut log = Log {
            earlier: first(t, more),
            users_before: users_before as usize,
            ..Default::default()
        };
        log.append(t, i64::MIN, end, at);
        log
    }

    /// A helper's chat (`helpers`), which has no sub-threads.
    pub fn helper(t: &Timeline, at: &Place) -> Self {
        let (times, rows) = rows(t, &[], at).into_iter().unzip();
        Log {
            rows,
            times,
            of_helper: true,
            ..Default::default()
        }
    }

    /// The messages behind the last one of a [`Log::part`], whose sub-threads are up to `from`.
    /// Returns what those of the next page are from.
    pub fn append(&mut self, t: &Timeline, from: i64, end: bool, at: &Place) -> i64 {
        self.memos.extend(t.notes.iter().cloned());
        let last = t.messages.last().filter(|_| !end);
        let to = last.map_or(i64::MAX, |m| m.created_at);
        let kids = at.kids().into_iter().map(|k| (k.created_at, k));
        let kids: Vec<_> = kids.filter(|(at, _)| (from..to).contains(at)).collect();
        for (time, row) in rows(t, &kids, at) {
            self.times.push(time);
            self.rows.push(row);
        }
        to
    }

    /// The row of the message `id` that has one of `terms`, else its first one.
    pub fn row_of(&self, id: i64, terms: &[Term]) -> Option<usize> {
        let its = |i: &usize| self.times.get(*i).is_some_and(|t| t.1 == id);
        let mut all = (0..self.rows.len()).filter(its);
        let has = |i: &usize| match &self.rows[*i] {
            Row::User(text)
            | Row::Steer(text)
            | Row::Assistant(text)
            | Row::Note(text)
            | Row::PassedOn { line: text, .. } => !find::marks(text, terms).is_empty(),
            Row::Diagram { src, .. } => !find::marks(src, terms).is_empty(),
            _ => false,
        };
        let first = all.clone().next()?;
        Some(all.find(has).unwrap_or(first))
    }

    /// What a page does not say of the turns: how the last one ended, which were rewound, and what
    /// each changed.
    pub fn turns(&mut self, turns: &[TurnInfo]) {
        for (i, (old, new)) in self.turns.iter().zip(turns).enumerate() {
            if old.finished_at.is_none() && new.finished_at.is_some() {
                self.folds.remove(&turn_key(i + 1));
            }
        }
        self.turns = turns.to_vec();
        let last = self.turns.last().filter(|t| t.ok == Some(false));
        let Some(last) = last else {
            self.failed = None;
            return;
        };
        match self.errors.get(&last.turn_id) {
            Some(why) => self.failed = Some(why.clone()),
            None if self.failed.is_none() => self.failed = Some(UNFINISHED.to_owned()),
            None => {}
        }
    }

    /// The computer said why `turn` failed; the turns may be here or still to come.
    pub fn told_failure(&mut self, turn: TurnId, why: String) {
        if self.turns.last().is_some_and(|t| t.turn_id == turn) {
            self.failed = Some(why.clone());
        }
        self.errors.insert(turn, why);
    }

    /// Something happened in this thread.
    pub fn apply(&mut self, e: Event, at: &Place) {
        if matches!(
            e,
            Event::MessageAppended { .. }
                | Event::ToolCallStarted { .. }
                | Event::ApprovalRequested { .. }
                | Event::TurnCompleted { .. }
        ) {
            self.end_thought();
        }
        if let Event::ApprovalResolved {
            approval_id,
            decision,
            ..
        } = &e
        {
            let its = |a: &&Approval| a.approval_id == *approval_id;
            if let Some(a) = self.asks.iter().chain(&self.answered).find(its) {
                let row = answered(a, *decision != ApprovalDecision::Deny, at);
                self.rows.push(Row::Answered(row));
            }
            self.answered.retain(|a| a.approval_id != *approval_id);
        }
        note_ask(&mut self.asks, &e);
        match e {
            Event::MessageAppended {
                role,
                text,
                message_id,
                ..
            } => {
                if self.live.as_ref().map(|(id, _)| id) == message_id.as_ref() {
                    self.live = None;
                }
                let steers = steers(message_id.as_deref());
                match role {
                    Role::User if steers => {}
                    Role::User => self.since = now_ms(),
                    Role::Assistant => self.reply.clone_from(&text),
                    Role::System => {}
                }
                if role == Role::User {
                    self.reply.clear();
                }
                let id = message_id.as_deref();
                let card = memo(id, &self.memos).or_else(|| passed(role, id, &text));
                let new = card.map_or_else(|| message(role, text, steers, at), |m| vec![m]);
                self.rows.extend(new);
            }
            // A new one comes right before its message.
            Event::NoteChanged { card, .. } => {
                match self.memos.iter_mut().find(|c| c.id == card.id) {
                    Some(c) => *c = card,
                    None => self.memos.push(card),
                }
            }
            Event::ToolCallStarted {
                call_id,
                name,
                input_summary,
                input_json,
                ..
            } => self.rows.push(Row::Step(Step::new(
                &call_id,
                &name,
                &input_summary,
                &input_json,
                now_ms(),
                at,
            ))),
            Event::ToolCallFinished {
                call_id,
                ok,
                output_excerpt,
                ..
            } => {
                let its = |r: &&mut Row| matches!(r, Row::Step(s) if s.call_id == call_id);
                if let Some(Row::Step(s)) = self.rows.iter_mut().rev().find(its) {
                    s.finish(ok, &output_excerpt, now_ms(), at);
                }
            }
            Event::PlanUpdated { entries, .. } => self.plan = entries,
            Event::TurnStarted { .. } => {
                self.failed = None;
                self.reply.clear();
            }
            Event::TurnCompleted {
                turn_id, ok, error, ..
            } => {
                self.live = None;
                let its = |t: &TurnInfo| t.turn_id == turn_id && t.finished_at.is_none();
                if let Some(i) = self.turns.iter().rposition(its) {
                    // Until the computer says more of it.
                    (self.turns[i].ok, self.turns[i].finished_at) = (Some(ok), Some(now_ms()));
                    self.folds.remove(&turn_key(i + 1));
                }
                self.failed = (!ok).then(|| error.unwrap_or_else(|| UNFINISHED.to_owned()));
                if let Some(e) = &self.failed {
                    self.errors.insert(turn_id, e.clone());
                }
            }
            _ => {}
        }
    }

    /// The steps have no changes and output of their own: these are their numbers, by call.
    pub fn number(&mut self, all: &HashMap<String, Numbers>) {
        for row in &mut self.rows {
            if let Row::Step(s) = row
                && let Some(n) = all.get(&s.call_id)
            {
                (s.words.added, s.words.removed, s.exit) = (n.added, n.removed, n.exit);
            }
        }
    }

    /// The user answers `id`: it is not asked for here any more.
    pub fn take_ask(&mut self, id: &ApprovalId) -> Option<Approval> {
        let at = self.asks.iter().position(|a| a.approval_id == *id)?;
        let a = self.asks.remove(at);
        self.answered.push(a.clone());
        Some(a)
    }

    /// The turns that `rows` are of, the last one also if it has no rows yet.
    pub fn stretches(&self) -> Vec<Stretch> {
        let begins = |(i, r): (usize, &Row)| matches!(r, Row::User(_)).then_some(i);
        let mut starts: Vec<usize> = self.rows.iter().enumerate().filter_map(begins).collect();
        let mut n = self.users_before + 1;
        // Of the turn that the page cuts, or of none.
        if starts.first() != Some(&0) {
            starts.insert(0, 0);
            n -= 1;
        }
        let ends = starts.iter().skip(1).copied().chain([self.rows.len()]);
        let all = starts.iter().zip(ends).enumerate();
        all.map(|(i, (start, end))| Stretch {
            n: n + i,
            rows: *start..end,
        })
        .collect()
    }

    /// The `n`-th turn, from 1.
    pub fn turn(&self, n: usize) -> Option<&TurnInfo> {
        self.turns.get(n.checked_sub(1)?)
    }

    /// Why a turn that is over did not end well.
    pub fn error_of(&self, t: &TurnInfo) -> Option<&str> {
        let known = self.errors.get(&t.turn_id).map(String::as_str);
        (t.ok == Some(false)).then(|| known.unwrap_or(UNFINISHED))
    }

    /// More of the agent's reasoning.
    pub fn think(&mut self, text: &str) {
        match self.thought() {
            Some(t) => t.text.push_str(text),
            None => self.rows.push(Row::Thought(Thought {
                text: text.to_owned(),
                started: now_ms(),
                ended: None,
            })),
        }
    }

    /// The reasoning that goes on. Only a card can come behind it.
    fn thought(&mut self) -> Option<&mut Thought> {
        let mut last = self.rows.iter_mut().rev();
        match last.find(|r| !matches!(r, Row::Kid(_)))? {
            Row::Thought(t) if t.ended.is_none() => Some(t),
            _ => None,
        }
    }

    fn end_thought(&mut self) {
        if let Some(t) = self.thought() {
            t.ended = Some(now_ms());
        }
    }

    /// The `nth` message of the user, counted from the thread's first, as it was sent, and the turn
    /// it began.
    pub fn said(&self, nth: usize) -> Option<(&str, Option<&TurnInfo>)> {
        let mut users = self.rows.iter().filter_map(|r| match r {
            Row::User(text) => Some(&**text),
            _ => None,
        });
        let text = users.nth(nth.checked_sub(self.users_before)?)?;
        Some((text, self.turns.get(nth)))
    }

    /// The last message of the user, as it was sent.
    pub fn last_said(&self) -> Option<&str> {
        self.rows.iter().rev().find_map(|r| match r {
            Row::User(text) => Some(&**text),
            _ => None,
        })
    }

    /// What each turn used, where the harness said.
    pub fn usages(&self) -> impl DoubleEndedIterator<Item = &Usage> {
        self.turns.iter().filter_map(|t| t.usage.as_ref())
    }

    /// The agent knows of no conversation: nothing was said since it was cleared.
    pub fn cleared(&self) -> bool {
        let last = self.rows.iter().rev().find_map(|r| match r {
            Row::User(_) => Some(false),
            Row::Note(text) if text == CONTEXT_CLEARED => Some(true),
            _ => None,
        });
        last == Some(true)
    }

    /// More of a streaming reply.
    pub fn stream(&mut self, message_id: String, text: &str) {
        self.end_thought();
        match &mut self.live {
            Some((id, so_far)) if *id == message_id => so_far.push_str(text),
            _ => self.live = Some((message_id, text.to_owned())),
        }
    }

    /// The streaming reply as rows, drawn after `rows`.
    pub fn live_rows(&self) -> Vec<String> {
        self.live
            .as_ref()
            .map_or(Vec::new(), |(_, text)| blocks(text))
    }

    /// When the message in row `i`, which began the `n`-th turn, came: by the computer's clock.
    pub fn said_when(&self, i: usize, n: usize) -> Option<i64> {
        let dated = self.times.get(i).map(|t| t.0).filter(|at| *at != LIVE);
        let began = || self.turn(n).map(|t| t.started_at);
        dated.or_else(began).filter(|at| *at > 0)
    }

    /// The last reply of the latest turn.
    pub fn reply(&self) -> &str {
        &self.reply
    }

    /// Where the latest turn begins, as far as it is loaded.
    pub fn latest(&self) -> usize {
        let asked = self.rows.iter().rposition(|r| matches!(r, Row::User(_)));
        asked.unwrap_or(0)
    }

    /// The agent reasons now.
    pub fn thinks(&self) -> bool {
        let mut last = self.rows.iter().rev();
        let last = last.find(|r| !matches!(r, Row::Kid(_)));
        matches!(last, Some(Row::Thought(t)) if t.ended.is_none())
    }

    /// The plan while some of it is left; a finished plan is not shown.
    pub fn open_plan(&self) -> &[PlanEntry] {
        if self.plan.iter().all(|e| e.status == PlanStatus::Completed) {
            &[]
        } else {
            &self.plan
        }
    }

    /// When the latest turn began, if that is not when the thread did.
    pub fn moved_to(&self) -> Option<i64> {
        let later = self.turns.len() > 1;
        self.turns.last().filter(|_| later).map(|t| t.started_at)
    }

    /// Put a sub-thread's card where its latest turn began, `when` by the server's clock. One
    /// that was seen to begin stays where it was put then.
    pub fn place(&mut self, kid: &ThreadId, when: i64) {
        self.times.resize(self.rows.len(), (LIVE, 0));
        let its = |r: &Row| matches!(r, Row::Kid(id) if id == kid);
        let Some(from) = self.rows.iter().position(its) else {
            return;
        };
        if self.times[from].0 == LIVE && when != LIVE {
            return;
        }
        let row = self.rows.remove(from);
        self.times.remove(from);
        let to = self.times.iter().position(|t| t.0 > when);
        let to = to.unwrap_or(self.rows.len());
        self.rows.insert(to, row);
        self.times.insert(to, (when, 0));
    }

    /// A sub-thread has started a turn: its card goes to the end.
    pub fn moved_here(&mut self, kid: &ThreadId) {
        self.place(kid, LIVE);
    }

    /// What the latest turn has come to, and the question its finished reply ends with, "" if
    /// none. While it works: the step it is on, else its latest step or reply. Otherwise why it
    /// failed, else its reply. Nothing of an earlier turn.
    pub fn outcome(&self, working: bool) -> (String, String) {
        if !working {
            return match &self.failed {
                Some(e) => (one_line(&error_text(e)), String::new()),
                None => split_question(&self.reply),
            };
        }
        // This turn only: a step that an earlier, stopped turn left open is not running.
        let turn = self.rows[self.latest()..].iter().rev();
        let running = turn.clone().filter_map(step).find(|s| s.ok.is_none());
        let latest = turn.clone().find_map(|r| match r {
            Row::Step(s) => Some(s.words()),
            Row::Assistant(_) | Row::Diagram { .. } if !self.reply.is_empty() => {
                Some(one_line(&self.reply))
            }
            _ => None,
        });
        let line = running.map(Step::words).or(latest).unwrap_or_default();
        (line, String::new())
    }
}

/// A reply as running text, without its Markdown marks, code blocks and tables: its start, and
/// apart from it the questions it ends with.
fn split_question(reply: &str) -> (String, String) {
    let mut code = false;
    let lines = reply.lines().filter_map(|l| {
        if l.trim_start().starts_with("```") {
            code = !code;
            return None;
        }
        let l = l.trim_start_matches(['#', '>', '-', '*', ' ']).trim();
        (!code && !l.is_empty() && !l.starts_with('|'))
            .then(|| l.replace("**", "").replace('`', ""))
    });
    let mut lines: Vec<String> = lines.collect();
    let mut question = String::new();
    if let Some(last) = lines.last_mut()
        && last.ends_with('?')
    {
        // Back over the sentences that are questions.
        let mut at = last.len();
        loop {
            let before = last[..at].trim_end();
            let body = before.strip_suffix(['.', '!', '?', ':']).unwrap_or(before);
            let start = [". ", "! ", "? ", ": "]
                .iter()
                .filter_map(|end| body.rfind(end).map(|i| i + 2))
                .max()
                .unwrap_or(0);
            if !before.ends_with('?') {
                break;
            }
            at = start;
            if at == 0 {
                break;
            }
        }
        question = last.split_off(at).trim().to_owned();
        last.truncate(last.trim_end().len());
        if last.is_empty() {
            lines.pop();
        }
    }
    lines.truncate(8);
    (lines.join(" "), question)
}

/// The key of the `n`-th turn, on the screen and in [`Log::folds`].
pub fn turn_key(n: usize) -> String {
    format!("turn {n}")
}

/// The rows of one turn.
#[derive(Debug, Clone, PartialEq)]
pub struct Stretch {
    /// Counted from the thread's first, which is 1; 0 for what came before it.
    pub n: usize,
    pub rows: Range<usize>,
}

/// The row of what the user said to `a`.
fn answered(a: &Approval, yes: bool, at: &Place) -> Answered {
    let label = |id: &str| at.label(id);
    let question = a.questions.first();
    Answered {
        call_id: a.call_id.clone(),
        words: describe(
            &a.tool_name,
            &a.input_summary,
            &a.input_json,
            at.root(),
            &label,
        )
        .into(),
        question: question.map_or(String::new(), |q| one_line(&q.question)),
        yes,
    }
}

pub fn step(row: &Row) -> Option<&Step> {
    match row {
        Row::Step(s) => Some(s),
        _ => None,
    }
}

/// Keep `asks`, what a thread's agent waits for, up to date with what happens in the thread.
pub fn note_ask(asks: &mut Vec<Approval>, e: &Event) {
    match e {
        Event::ApprovalRequested {
            thread_id,
            approval_id,
            tool_name,
            input_summary,
            input_json,
            call_id,
        } => asks.push(Approval {
            approval_id: approval_id.clone(),
            thread_id: thread_id.clone(),
            call_id: call_id.clone(),
            tool_name: tool_name.clone(),
            input_summary: input_summary.clone(),
            input_json: input_json.clone(),
            questions: Vec::new(),
        }),
        Event::QuestionAsked {
            approval_id,
            questions,
            ..
        } => {
            if let Some(a) = asks.iter_mut().find(|a| a.approval_id == *approval_id) {
                a.questions.clone_from(questions);
            }
        }
        Event::ApprovalResolved { approval_id, .. } => {
            asks.retain(|a| a.approval_id != *approval_id);
        }
        _ => {}
    }
}

/// The thread whose chat an event is part of.
pub fn of(e: &Event) -> Option<&ThreadId> {
    match e {
        Event::MessageAppended { thread_id, .. }
        | Event::ToolCallStarted { thread_id, .. }
        | Event::ToolCallFinished { thread_id, .. }
        | Event::ApprovalRequested { thread_id, .. }
        | Event::QuestionAsked { thread_id, .. }
        | Event::ApprovalResolved { thread_id, .. }
        | Event::PlanUpdated { thread_id, .. }
        | Event::NoteChanged { thread_id, .. }
        | Event::TurnStarted { thread_id, .. }
        | Event::TurnCompleted { thread_id, .. } => Some(thread_id),
        _ => None,
    }
}

/// Messages in order, each followed by the steps taken after it, and each of `kids` (oldest
/// first, each with its time) before the first of them that is newer. With each row its `times`.
fn rows(t: &Timeline, kids: &[(i64, &Thread)], at: &Place) -> Vec<((i64, i64), Row)> {
    let mut rows = Vec::new();
    let mut kids = kids.iter().peekable();
    let mut add = |time: i64, id: i64, new: Vec<Row>| {
        while let Some((when, k)) = kids.next_if(|(when, _)| *when < time) {
            rows.push(((*when, 0), Row::Kid(k.id.clone())));
        }
        rows.extend(new.into_iter().map(|row| ((time, id), row)));
    };
    let steps = |after: i64, add: &mut dyn FnMut(i64, i64, Vec<Row>)| {
        for c in t.tool_calls.iter().filter(|c| c.after_message_id == after) {
            let (name, summary) = (&c.name, &c.input_summary);
            let mut s = Step::new(&c.call_id, name, summary, &c.input_json, c.started_at, at);
            if let Some(ok) = c.ok {
                let output = c.output_excerpt.as_deref().unwrap_or_default();
                s.finish(ok, output, c.finished_at.unwrap_or(c.started_at), at);
            }
            add(c.started_at, 0, vec![Row::Step(s)]);
        }
    };
    steps(0, &mut add);
    for m in &t.messages {
        let steers = steers(m.message_id.as_deref());
        let id = m.message_id.as_deref();
        let card = memo(id, &t.notes).or_else(|| passed(m.role, id, &m.text));
        let new = card.map_or_else(|| message(m.role, m.text.clone(), steers, at), |m| vec![m]);
        add(m.created_at, m.id, new);
        steps(m.id, &mut add);
    }
    add(i64::MAX, 0, Vec::new());
    rows
}

/// Where the page before `t` ends, if there is one.
fn first(t: &Timeline, more: bool) -> Option<i64> {
    t.messages.first().map(|m| m.id).filter(|_| more)
}

/// The card that stands for a message with this id, if it is here.
fn memo(message_id: Option<&str>, cards: &[NoteCard]) -> Option<Row> {
    let id = message_id?.strip_prefix(NOTE)?.parse().ok()?;
    let there = cards.iter().any(|c| c.id == id);
    there.then_some(Row::Memo(id))
}

/// The line for a message that says what the main agent passed on.
fn passed(role: Role, message_id: Option<&str>, text: &str) -> Option<Row> {
    let passed = PassedOn::parse(role, message_id, text)?;
    Some(Row::PassedOn {
        to: ThreadId(passed.thread.to_owned()),
        line: passed_line(&passed),
    })
}

/// Whether a message of the user with this id steered a turn instead of starting one.
fn steers(message_id: Option<&str>) -> bool {
    message_id == Some(STEERED)
}

fn message(role: Role, text: String, steers: bool, at: &Place) -> Vec<Row> {
    match role {
        Role::User if steers => vec![Row::Steer(text)],
        Role::User => vec![Row::User(text)],
        Role::Assistant => {
            let row = |b: String| match diagram(&b) {
                Some((kind, src)) => Row::Diagram {
                    kind,
                    src: src.to_owned(),
                },
                None => Row::Assistant(b),
            };
            blocks(&text).into_iter().map(row).collect()
        }
        // Its card says it.
        Role::System if at.kids().iter().any(|k| is_report(&text, &k.title)) => Vec::new(),
        Role::System => vec![Row::Note(text)],
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::model::tests::{msg, project, thread, tid};
    use bunshn_protocol::{ApprovalId, ToolCall, TurnId};

    /// The chat of thread "t", whose sub-threads are "early" (made at 5) and "late" (at 25).
    struct Chat {
        log: Log,
        threads: Vec<Thread>,
        projects: Vec<Project>,
    }

    impl Chat {
        fn new() -> Self {
            let kid = |id: &str, created_at| Thread {
                parent_id: Some(tid("t")),
                created_at,
                ..thread(id, "p", 0)
            };
            Chat {
                log: Log::default(),
                threads: vec![kid("late", 25), kid("early", 5), thread("t", "p", 0)],
                projects: vec![project("p", "shop")],
            }
        }

        fn with(&mut self, f: impl FnOnce(&mut Log, &Place)) -> &mut Self {
            let at = Place {
                id: &tid("t"),
                projects: &self.projects,
                threads: &self.threads,
            };
            f(&mut self.log, &at);
            self
        }

        fn hear(&mut self, events: Vec<Event>) -> &mut Self {
            self.with(|log, at| events.into_iter().for_each(|e| log.apply(e, at)))
        }

        /// For each of its rows, whether its turn was rewound.
        fn undone(&self) -> Vec<bool> {
            let of = |s: Stretch| {
                let undone = self.log.turn(s.n).is_some_and(|t| t.reverted);
                s.rows.map(move |_| undone)
            };
            self.log.stretches().into_iter().flat_map(of).collect()
        }

        /// Its rows, one word or sentence for each.
        fn shows(&self) -> Vec<String> {
            let words = |r: &Row| match r {
                Row::User(t) | Row::Steer(t) | Row::Assistant(t) => t.clone(),
                Row::Diagram { .. } => "diagram".to_owned(),
                Row::Note(t) => format!("note: {t}"),
                Row::PassedOn { line, .. } => format!("passed on: {line}"),
                Row::Memo(id) => format!("memo: {id}"),
                Row::Step(s) if s.on_card => format!("({})", s.words()),
                Row::Step(s) => s.words(),
                Row::Kid(id) => format!("[{}]", id.0),
                Row::Thought(t) => format!("thought: {}", t.text),
                Row::Answered(a) => format!("{}: {}", a.yes, a.words.target),
            };
            self.log.rows.iter().map(words).collect()
        }
    }

    #[test]
    fn a_steer_begins_no_turn() {
        let steer = || Message {
            message_id: Some(STEERED.into()),
            ..msg(2, Role::User, "steer")
        };
        let page = Timeline {
            messages: vec![
                msg(1, Role::User, "one"),
                steer(),
                msg(3, Role::User, "two"),
            ],
            ..Default::default()
        };
        let mut chat = Chat::new();
        chat.log.turns(&[false, true].map(|r| turn(Some(true), r)));
        chat.with(|log, at| log.load(page, false, 0, at));
        chat.log.rows.retain(|r| !matches!(r, Row::Kid(_)));
        chat.log.turns(&[false, true].map(|r| turn(Some(true), r)));
        assert_eq!(chat.undone(), [false, false, true]);
        assert_eq!(chat.log.last_said(), Some("two"));
        chat.hear(vec![Event::MessageAppended {
            thread_id: tid("t"),
            role: Role::User,
            text: "now".into(),
            message_id: Some(STEERED.into()),
        }]);
        assert_eq!(chat.undone().last(), Some(&true));
        assert_eq!(chat.log.last_said(), Some("two"));
    }

    pub fn say(role: Role, text: &str) -> Event {
        Event::MessageAppended {
            thread_id: tid("t"),
            role,
            text: text.into(),
            message_id: None,
        }
    }

    pub fn start(call: &str, name: &str, input: &str) -> Event {
        Event::ToolCallStarted {
            thread_id: tid("t"),
            call_id: call.into(),
            name: name.into(),
            input_summary: call.into(),
            input_json: input.into(),
        }
    }

    fn finish(call: &str, ok: bool, output: &str) -> Event {
        Event::ToolCallFinished {
            thread_id: tid("t"),
            call_id: call.into(),
            ok,
            output_excerpt: output.into(),
        }
    }

    fn end(error: Option<&str>) -> Event {
        Event::TurnCompleted {
            thread_id: tid("t"),
            turn_id: TurnId("x".into()),
            ok: error.is_none(),
            error: error.map(Into::into),
            usage: None,
        }
    }

    pub fn turn(ok: Option<bool>, reverted: bool) -> TurnInfo {
        TurnInfo {
            turn_id: TurnId("x".into()),
            thread_id: tid("t"),
            started_at: 0,
            finished_at: None,
            ok,
            has_checkpoint: false,
            reverted,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        }
    }

    fn call(id: &str, after: i64) -> ToolCall {
        ToolCall {
            thread_id: tid("t"),
            call_id: id.into(),
            name: "Bash".into(),
            input_summary: id.into(),
            input_json: String::new(),
            ok: Some(true),
            output_excerpt: None,
            after_message_id: after,
            started_at: after * 10 + 1,
            finished_at: None,
        }
    }

    /// Messages with these ids, each sent at ten times its id.
    fn page(ids: std::ops::Range<i64>) -> Timeline {
        let at = |id| Message {
            created_at: id * 10,
            ..msg(id, Role::User, &id.to_string())
        };
        Timeline {
            messages: ids.map(at).collect(),
            ..Default::default()
        }
    }

    use bunshn_protocol::Message;

    #[test]
    fn a_sub_thread_shows_where_it_was_started() {
        let mut chat = Chat::new();
        let newest = Timeline {
            tool_calls: vec![call("a", 2), call("b", 3)],
            ..page(2..4)
        };
        chat.with(|log, at| log.load(newest, true, 2, at));
        // "early" is from before this page, so it waits at the top.
        let shown = ["[early]", "2", "Ran a", "[late]", "3", "Ran b"];
        assert_eq!(chat.shows(), shown);
        assert_eq!((chat.log.earlier, chat.log.since), (Some(2), 30));
        chat.with(|log, at| log.prepend(&page(0..2), false, 0, at));
        let shown = ["0", "[early]", "1", "2", "Ran a", "[late]", "3", "Ran b"];
        assert_eq!(chat.shows(), shown);
        // Two rows came in front of "2", which was the second.
        assert_eq!((chat.log.earlier, chat.log.prepended), (None, 2));
    }

    #[test]
    fn all_of_a_rewound_turn_is_marked() {
        let mut chat = Chat::new();
        let newest = Timeline {
            tool_calls: vec![call("a", 2), call("b", 3)],
            ..page(2..4)
        };
        // It may be known before the page is there.
        let turns = [false, false, true, true].map(|r| turn(Some(true), r));
        chat.log.turns(&turns[..3]);
        chat.with(|log, at| log.load(newest, true, 2, at));
        let undone = |chat: &Chat| {
            let rows = chat.shows().into_iter().zip(chat.undone());
            let its: Vec<_> = rows.filter(|(_, u)| *u).map(|(row, _)| row).collect();
            its.join(", ")
        };
        assert_eq!(undone(&chat), "2, Ran a, [late]");
        chat.log.turns(&turns);
        assert_eq!(undone(&chat), "2, Ran a, [late], 3, Ran b");
        // What comes in front or after it is not.
        chat.with(|log, at| log.prepend(&page(0..2), false, 0, at));
        chat.hear(vec![say(Role::User, "Again"), start("c", "Bash", "")]);
        assert_eq!(undone(&chat), "2, Ran a, [late], 3, Ran b");
    }

    #[test]
    fn what_a_card_shows_is_not_said_twice() {
        let mut chat = Chat::new();
        let wait = r#"{"thread_id":"late"}"#;
        chat.hear(vec![
            start("one", "mcp__bunshn__spawn_thread", r#"{"title":"late"}"#),
            finish("one", true, r#"{"thread_id":"late"}"#),
            start("two", "mcp__bunshn__wait_thread", wait),
            say(Role::System, "\u{201c}late\u{201d} finished:\n\nIt works."),
            start("three", "TodoWrite", "{}"),
        ]);
        let hidden = [
            "(Started sub-thread late)",
            "(Waiting on \u{201c}late\u{201d})",
            "(Updating the plan)",
        ];
        assert_eq!(chat.shows(), hidden);
        // What went wrong shows, and what has no card.
        chat.log.rows.clear();
        chat.hear(vec![
            start("one", "mcp__bunshn__spawn_thread", r#"{"title":"new"}"#),
            finish("one", false, "too many threads"),
            start("two", "mcp__bunshn__wait_thread", r#"{"thread_id":"far"}"#),
            say(Role::System, "\u{201c}far\u{201d} finished."),
        ]);
        let shown = [
            "Started sub-thread new",
            "Waiting on far",
            "note: \u{201c}far\u{201d} finished.",
        ];
        assert_eq!(chat.shows(), shown);
        // A script has the line of what it did, and one of its own only if it could not begin.
        chat.log.rows.clear();
        let run = |id: &str| start(id, "mcp__bunshn__run_script", r#"{"name":"Count"}"#);
        chat.hear(vec![run("one"), finish("one", true, "3")]);
        assert!(
            chat.log
                .rows
                .iter()
                .all(|r| matches!(r, Row::Step(s) if s.on_card))
        );
        chat.hear(vec![run("two"), finish("two", false, "no code")]);
        assert!(matches!(chat.log.rows.last(), Some(Row::Step(s)) if !s.on_card));
    }

    #[test]
    fn a_card_has_only_the_latest_turn() {
        let mut chat = Chat::new();
        let mut after = |events: Vec<Event>, working| {
            let log = &chat.hear(events).log;
            let (line, question) = log.outcome(working);
            [line, question]
        };
        let ask = say(Role::User, "Do\nit");
        assert_eq!(after(vec![ask], true), ["", ""]);
        // Two steps at once: the one still running counts, not the latest.
        let two = vec![
            start("a", "Bash", ""),
            start("b", "Bash", ""),
            finish("b", true, ""),
        ];
        assert_eq!(after(two, true), ["Running a", ""]);
        let done = after(vec![finish("a", true, "")], true);
        assert_eq!(done, ["Ran b", ""]);
        let reply = "## Done\n\nAll **three** pass.\n\n```\nok\n```\n\nShall I push?";
        let finished = after(vec![say(Role::Assistant, reply), end(None)], false);
        assert_eq!(finished, ["Done All three pass.", "Shall I push?"]);
        // The next turn has none of the last one's steps or reply, running or not.
        let next = after(vec![say(Role::User, "More")], true);
        assert_eq!(next, ["", ""]);
        assert_eq!(after(vec![], false), ["", ""]);
        // A turn that broke off in a step says so, and that step does not count later.
        let broken = vec![start("c", "Bash", ""), end(Some("no credit"))];
        let failed = after(broken, false);
        assert_eq!(failed, ["Turn failed: no credit", ""]);
        let again = after(vec![say(Role::User, "Again")], true);
        assert_eq!(again, ["", ""]);
    }

    #[test]
    fn the_question_a_reply_ends_with_is_kept_apart() {
        let long = "It passes. ".repeat(100);
        let asks = format!("{long}\n\nPushed nothing yet. Shall I push? Or wait?");
        let (line, question) = split_question(&asks);
        assert!(line.ends_with("Pushed nothing yet."), "{line}");
        assert_eq!(question, "Shall I push? Or wait?");
        // Past the lines that are kept, it is still there.
        let many = "A line.\n".repeat(20) + "- **Which** one?";
        assert_eq!(split_question(&many).1, "Which one?");
        assert_eq!(
            split_question("Shall I?"),
            (String::new(), "Shall I?".into())
        );
        let told = split_question("Why? It was full.");
        assert_eq!(told, ("Why? It was full.".into(), String::new()));
    }

    #[test]
    fn a_turn_cut_by_the_page_has_its_reply() {
        let mut chat = Chat::new();
        let page = Timeline {
            messages: vec![msg(7, Role::Assistant, "Half")],
            tool_calls: vec![call("a", 7)],
            ..Default::default()
        };
        chat.with(|log, at| log.load(page, true, 1, at));
        assert_eq!(chat.log.outcome(false).0, "Half");
    }

    #[test]
    fn a_sub_thread_moves_with_its_second_turn() {
        let at = |started_at| TurnInfo {
            started_at,
            ..turn(None, false)
        };
        let mut log = Log::default();
        log.turns(&[at(1_000)]);
        assert_eq!(log.moved_to(), None);
        log.turns(&[at(1_000), at(100_000)]);
        assert_eq!(log.moved_to(), Some(100_000));
    }

    #[test]
    fn how_the_last_turn_ended_is_known_after_a_restart() {
        let [broke, went_well] = [false, true].map(|ok| turn(Some(ok), false));
        let mut chat = Chat::new();
        let mut line = |turns: &[TurnInfo]| {
            chat.with(|log, at| {
                log.load(page(1..2), false, 0, at);
                log.turns(turns);
            });
            chat.log.outcome(false).0
        };
        assert_eq!(line(std::slice::from_ref(&broke)), "Did not finish");
        assert_eq!(line(&[broke.clone(), went_well]), "");
        assert_eq!(line(&[]), "");
        // The reason stays when it is known.
        chat.hear(vec![end(Some("no credit"))]);
        chat.with(|log, at| log.load(page(1..2), false, 0, at));
        chat.log.turns(&[broke]);
        assert_eq!(chat.log.outcome(false).0, "Turn failed: no credit");
    }

    #[test]
    fn events_go_on_where_the_page_ends() {
        let mut chat = Chat::new();
        chat.threads.retain(|t| t.id == tid("t"));
        let ask = Approval {
            approval_id: ApprovalId("ap".into()),
            thread_id: tid("t"),
            call_id: None,
            tool_name: "Write".into(),
            input_summary: "f.txt".into(),
            input_json: String::new(),
            questions: vec![],
        };
        let newest = Timeline {
            tool_calls: vec![call("b", 1), call("a", 0)],
            approvals: vec![ask],
            ..page(1..3)
        };
        chat.with(|log, at| log.load(newest, false, 0, at));
        assert_eq!(chat.shows(), ["Ran a", "1", "Ran b", "2"]);
        assert_eq!(chat.log.asks.len(), 1);
        chat.hear(vec![Event::ApprovalResolved {
            approval_id: ApprovalId("ap".into()),
            decision: bunshn_protocol::ApprovalDecision::AllowOnce,
            thread_id: tid("t"),
        }]);
        assert!(chat.log.asks.is_empty());

        // Streaming text shows as one extra row until its message lands.
        for part in ["Hel", "lo"] {
            chat.log.stream("m1".into(), part);
        }
        assert_eq!(chat.log.live_rows(), ["Hello"]);
        chat.hear(vec![Event::MessageAppended {
            thread_id: tid("t"),
            role: Role::Assistant,
            text: "Hello".into(),
            message_id: Some("m1".into()),
        }]);
        assert!(chat.log.live.is_none());
        chat.hear(vec![start("c", "Bash", ""), finish("c", false, "")]);
        assert_eq!(chat.shows()[4..], ["true: f.txt", "Hello", "Ran c"]);
    }

    #[test]
    fn the_plan_is_tracked_while_running() {
        let mut chat = Chat::new();
        let mut plan = |entries: &[PlanStatus]| {
            let entry = |status: &PlanStatus| PlanEntry {
                content: "x".into(),
                status: *status,
            };
            let entries = entries.iter().map(entry).collect();
            let thread_id = tid("t");
            chat.hear(vec![Event::PlanUpdated { thread_id, entries }]);
            chat.log.open_plan().len()
        };
        assert_eq!(plan(&[PlanStatus::Completed, PlanStatus::InProgress]), 2);
        assert_eq!(plan(&[PlanStatus::Completed]), 0);
    }
}
