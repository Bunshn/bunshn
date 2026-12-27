//! What the chat screen draws.

use bunshn_client::unsent::answers_in;
use bunshn_client::words::{
    Permit, Text, TextKind, error_text, fmt_secs, permit, run_summary, shorten,
};
use bunshn_protocol::{
    Approval, ChildReport, HalfAnswer, MessageTo, PlanStatus, QueuedPrompt, Secret, ThreadId,
    ThreadStatus, TurnInfo, Workspace,
};

use crate::attach::{self, Attached};
use crate::log::{Log, Place, Row, Step};
use crate::memory::MemoInfo;
use crate::model::{self, State};
use crate::places::{Lead, Spot};
use crate::runs::CommandIs;
use crate::setup::{Runs, Setup};
use crate::usage::Used;
use crate::{Hold, Inner, Link, Status, key, now_ms};

/// How much of an agent's work the chat shows, with the desktop's names.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Detail {
    /// Every step.
    ShowAll,
    /// Each run of steps is one line, with the failed and running ones named under it.
    Summarised,
    /// Only the prompt and the answer of each turn.
    Minimal,
}

/// One step of a folded run.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Act {
    /// For `Core::step`.
    pub id: String,
    pub icon: String,
    pub verb: String,
    pub target: String,
    pub failed: bool,
    pub running: bool,
}

/// One item of the open thread.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Item {
    User {
        text: String,
        files: Vec<Attached>,
    },
    /// Markdown, and what it points to: `Core::image` loads an image that is not a web
    /// address, `Core::file` a file.
    Assistant {
        text: String,
        images: Vec<String>,
        files: Vec<String>,
    },
    /// An HTML page the agent wrote.
    Html {
        src: String,
    },
    /// A Mermaid or SVG drawing; `Core::picture(src)` has its image.
    Diagram {
        src: String,
    },
    Note {
        text: String,
    },
    /// What an agent did with a note of the memory.
    Memo {
        memo: MemoInfo,
    },
    /// A sub-thread's report, which came as a prompt: folded to `heading`, it opens to `text`
    /// (Markdown, "" when there is no reply).
    Report {
        heading: String,
        ok: bool,
        text: String,
        images: Vec<String>,
        files: Vec<String>,
        /// The sub-thread, if it is still there.
        thread_id: Option<String>,
    },
    /// "Ran", "cargo test". `Core::step(id)` has what went in and came back.
    Step {
        id: String,
        verb: String,
        target: String,
        failed: bool,
    },
    /// Steps in a row. `summary` says what the finished ones did, "" if none has finished.
    Run {
        summary: String,
        acts: Vec<Act>,
    },
    /// The agent's reasoning, folded to `heading`. `text` is "" when the agent keeps it to itself.
    Thought {
        heading: String,
        text: String,
    },
    /// The files a finished turn changed; `Core::changes` has them.
    Changed {
        turn_id: String,
        /// "Turn 3".
        title: String,
        files: u32,
        additions: u32,
        deletions: u32,
    },
    /// Something an agent showed, started or wrote on. `is` says how a command is.
    Place {
        spot: Spot,
        title: String,
        /// "Running · 12 min · its last line", "Line 12", "Scratchpad · 2 of 4 tasks done".
        line: String,
        is: CommandIs,
    },
    SubThread {
        card: Card,
    },
    Asks {
        ask: Ask,
    },
    /// The last turn did not end well.
    Failed {
        why: String,
        /// Its message can be sent again: `Core::retry`.
        again: bool,
    },
}

/// A sub-thread's latest turn, where that turn began. `Core::open` opens its chat.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Card {
    pub thread_id: String,
    pub title: String,
    pub status: Status,
    /// Its last turn did not end well.
    pub failed: bool,
    /// It has finished its turn well or said something.
    pub done: bool,
    /// "Turn 2 · 1m 12s", or as much of it as is known.
    pub when: String,
    /// The prompt that started the turn, "" if not known.
    pub asked: String,
    /// What its finished steps did, in one line.
    pub steps: String,
    /// What it does, its reply or why it failed, "" if nothing yet.
    pub line: String,
    /// The question its finished reply ends with, to be shown whole after `line`.
    pub question: String,
    pub ask: Option<Ask>,
    /// The thread further down that has waited longest for the user: `Core::show_ask` opens what
    /// it asks. "" if there is none.
    pub below: String,
    /// How many of those ask.
    pub asking: u32,
}

/// What an agent asks before it goes on: a permission (`Core::answer`), or the answers to its
/// questions (`Core::reply`).
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Ask {
    pub id: String,
    /// "" where `questions` say it.
    pub title: String,
    /// All that the permission allows: the user says yes to every line.
    /// shortcut: read again with each change of the chat, about 50 ms for the longest one (1 MB); a
    /// call of its own once such long ones are common.
    pub lines: Vec<AskLine>,
    /// The names of the keys that the user enters with a yes (`Core::allow_with_keys`).
    pub keys: Vec<String>,
    pub questions: Vec<Question>,
    /// This is what was kept of it, so it cannot be answered.
    pub closed: bool,
    /// What is typed under a permission, to say with a no (`Core::deny`).
    pub instead: String,
    /// Goes up when `questions` or `instead` have what was not filled in here (`Core::fill`).
    pub filled: u32,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct AskLine {
    pub text: String,
    pub kind: LineKind,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum LineKind {
    /// Says what the lines below it are: a file, an argument, the folder of a command.
    Name,
    Prose,
    Code,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Question {
    pub text: String,
    /// Empty: it wants free text.
    pub options: Vec<Choice>,
    /// More than one may be picked.
    pub multi: bool,
    /// An answer of one's own is allowed.
    pub other: bool,
    /// The options picked and what is typed so far, here or on another device.
    pub picked: Vec<String>,
    pub typed: String,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Choice {
    pub label: String,
    pub about: String,
}

/// `key` stays with its item while others come in before and after it, so that they do not move
/// what is being read.
/// shortcut: a new connection numbers the items afresh, so what came in meanwhile moves the page;
/// use message ids once `MessageAppended` has them.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Shown {
    pub key: String,
    pub item: Item,
    /// Its turn was rewound: what it did to the files is undone.
    pub undone: bool,
    /// Of a message of the user that something can be done with.
    pub said: Option<Said>,
}

/// What can be done with a message of the user, while its thread does not work.
#[derive(uniffi::Record, Debug, Clone, Copy, PartialEq)]
pub struct Said {
    /// For `Core::edit_from` and `Core::fork_from`.
    pub nth: u32,
    /// What its turn did to the files can be undone.
    pub edit: bool,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Chat {
    /// Tells chats apart, also those of threads that are still to be made.
    pub key: String,
    /// "" until the first message has made the thread.
    pub thread_id: String,
    /// "" for a new thread that is not under another one.
    pub title: String,
    /// What it will start with, while that can be changed.
    pub setup: Option<Setup>,
    /// What it runs on, once it is made.
    pub runs: Option<Runs>,
    /// The project it is in, and the branch it works on; no branch while it is still to be made.
    pub project: String,
    pub branch: String,
    pub status: Status,
    /// Goes up when the message box gets a text that was not typed in it: read `Core::text`.
    pub refilled: u32,
    /// The first message here, when the server has earlier ones: `Core::earlier` gets them.
    pub first: Option<i64>,
    /// Not 0: these are messages from before the end, and `Core::latest` goes there. Each part has
    /// its number.
    pub part: u32,
    /// The last message here, when the server has later ones: `Core::later` gets them.
    pub newer: Option<i64>,
    /// The key of the item that was gone to, "" if none, and how often one was.
    pub spot: String,
    pub went: u32,
    /// Oldest first, the reply still streaming included.
    pub items: Vec<Shown>,
    /// The last request that failed, "" if none.
    pub error: String,
    /// What was said, in any chat, waits for this.
    pub hold: Option<Hold>,
    /// Subagents still running, each by what it was asked to do.
    pub agents: Vec<String>,
    /// The agent's plan while some of it is left.
    pub tasks: Vec<Task>,
    /// Messages that wait for the end of the turn, oldest first.
    pub queued: Vec<Queued>,
    /// What it has used so far.
    pub used: Option<Used>,
    /// How many turns changed files and were not rewound. While there is one, `Core::changes` has
    /// what the whole thread changed.
    pub changes: u32,
    /// What is attached to the message in the box, on any device.
    pub files: Vec<Attached>,
    /// The message in the box goes by itself once this is over, "" if it does not.
    /// `Core::hold_back` keeps it.
    pub waits: String,
    /// The computer is away, and this phone keeps nothing of the chat.
    pub missing: bool,
}

/// A message that waits. `Core::unqueue` takes it back.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Queued {
    pub id: i64,
    pub text: String,
}

/// One task of the agent's plan.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Task {
    pub text: String,
    pub state: TaskState,
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum TaskState {
    Pending,
    Active,
    Done,
}

/// Adds `next`, to the run before it if both are steps.
fn push(items: &mut Vec<Shown>, mut next: Shown) {
    if let Some(last) = items.last_mut()
        && last.undone == next.undone
        && let Item::Run { acts, .. } = &mut last.item
        && let Item::Run { acts: more, .. } = &mut next.item
    {
        acts.append(more);
        return;
    }
    items.push(next);
}

/// Says what each run did, counting the steps that have finished.
fn sum_up(items: &mut [Shown]) {
    for shown in items {
        if let Item::Run { summary, acts } = &mut shown.item {
            let done = acts.iter().filter(|a| !a.running);
            let done: Vec<_> = done.map(|a| (&*a.icon, &*a.target)).collect();
            *summary = run_summary(&done);
        }
    }
}

impl Inner {
    /// The open chat, with as much of the agent's work as `detail` says. [`Detail::Minimal`]
    /// leaves out steps and what the agent wrote before the last one of a turn.
    pub fn chat(&self, detail: Detail) -> Option<Chat> {
        let to = self.state.open.as_ref()?;
        let t = self.state.open_thread();
        if t.is_none() && matches!(to, MessageTo::Thread(_)) {
            return None;
        }
        let nothing = Log::default();
        let live = self.state.log().unwrap_or(&nothing);
        let log = self.state.shown_log().unwrap_or(&nothing);
        let at = self.state.whereabouts();
        let part = at.part > 0;
        let mut spot = None;
        let starting = self.starting(to);
        let status = match (t, starting) {
            (Some(t), _) => t.status.into(),
            (None, Some(_)) => Status::Working,
            (None, None) => Status::Idle,
        };
        let mut items = Vec::new();
        let mut number = -log.prepended;
        // Those of a part are others than those of the end.
        let numbered = |n: i64| match at.part {
            0 => n.to_string(),
            part => format!("{part} {n}"),
        };
        // The turn whose cards are added.
        let placed = std::cell::Cell::new(0);
        let keyed = std::cell::Cell::new(number);
        let mut add = |item: Option<Item>, undone: bool, moves: bool, said: Option<Said>| {
            if let Some(item) = item {
                let key = match &item {
                    Item::SubThread { card } => format!("thread {}", card.thread_id),
                    Item::Asks { ask } => format!("ask {}", ask.id),
                    Item::Changed { turn_id, .. } => format!("changed {turn_id}"),
                    Item::Place { spot, .. } => format!("place {} {spot:?}", placed.get()),
                    _ => numbered(number),
                };
                let shown = Shown {
                    key,
                    item,
                    undone,
                    said,
                };
                push(&mut items, shown);
            }
            // Cards have no number: they move, and the other rows keep theirs. The files of a turn
            // come in behind its rows later on.
            number += i64::from(!moves);
            keyed.set(number);
        };
        let idle = t.is_some_and(|t| t.status == ThreadStatus::Idle);
        let marks = model::work(&log.rows).into_iter().zip(log.undone());
        let mut turn = log.users_before;
        let mut leads: Vec<&Lead> = Vec::new();
        // What a turn led to, at its end.
        let places = |leads: &mut Vec<&Lead>, turn: usize| {
            placed.set(turn);
            let its = turn.checked_sub(1).and_then(|n| log.turns.get(n));
            let cards = self
                .state
                .places(leads, its.map(|t| (turn, t)), self.online());
            leads.clear();
            (cards, its.is_some_and(|t| t.reverted))
        };
        for (i, (row, (work, undone))) in log.rows.iter().zip(marks).enumerate() {
            let here = at.row == Some(i);
            if let Row::Step(Step { lead: Some(l), .. }) = row {
                leads.push(l);
            }
            if matches!(row, Row::User(_)) {
                let (cards, undone) = places(&mut leads, turn);
                for card in cards {
                    add(Some(card), undone, true, None);
                }
                if let Some((item, undone)) = changed(log, turn) {
                    add(Some(item), undone, true, None);
                }
                turn += 1;
            }
            let item = match row {
                _ if work && detail == Detail::Minimal && !here => None,
                Row::Step(s) if detail == Detail::Summarised => {
                    self.state.item(row, log).map(|_| Item::Run {
                        summary: String::new(),
                        acts: vec![Act {
                            id: s.call_id.clone(),
                            icon: s.icon.to_owned(),
                            verb: s.verb().to_owned(),
                            target: s.target.clone(),
                            failed: s.ok == Some(false),
                            running: s.ok.is_none(),
                        }],
                    })
                }
                _ => self.state.item(row, log),
            };
            let mut said = None;
            if let Row::User(_) = row {
                let nth = turn - 1;
                let its = log.said(nth).and_then(|(_, turn)| turn);
                // What a sub-thread reports was not said by the user.
                said = matches!(item, Some(Item::User { .. }) if idle).then(|| Said {
                    nth: nth as u32,
                    edit: !part && its.is_some_and(|t| t.has_checkpoint && !t.reverted),
                });
            }
            if here && item.is_some() {
                spot = Some(numbered(keyed.get()));
            }
            add(item, undone, matches!(row, Row::Kid(_)), said);
        }
        // What streams in goes over them, where it stays once it is all there.
        for text in log.live_rows() {
            let item = Item::Assistant {
                text,
                images: Vec::new(),
                files: Vec::new(),
            };
            add(Some(item), false, false, None);
        }
        // The turn may go on behind a part.
        if at.newer.is_none() {
            let (cards, undone) = places(&mut leads, turn);
            for card in cards {
                add(Some(card), undone, true, None);
            }
            if let Some((item, undone)) = changed(log, turn) {
                add(Some(item), undone, true, None);
            }
        }
        let mut last = |item| add(Some(item), false, false, None);
        if let Some(u) = starting.filter(|_| !part) {
            last(Item::User {
                text: u.text.clone(),
                files: u.files.iter().cloned().map(attach::there).collect(),
            });
        }
        if let Some(e) = &log.failed {
            let why = error_text(e);
            let again = idle && log.last_said().is_some();
            last(Item::Failed { why, again });
        }
        for a in &log.asks {
            let ask = self.state.ask_in(a, log);
            last(Item::Asks { ask });
        }
        sum_up(&mut items);
        let project = self.state.project_of(to);
        let mut projects = self.state.projects.iter();
        let project = projects.find(|p| Some(&p.id) == project);
        let branch = t.and_then(|t| match &t.workspace {
            Workspace::Worktree { branch, .. } => t.branch.as_ref().or(Some(branch)),
            Workspace::Main | Workspace::Folder { .. } => t.branch.as_ref(),
        });
        let waits = |p: &&QueuedPrompt| t.is_some_and(|t| t.id == p.thread_id);
        let queued = |p: &QueuedPrompt| Queued {
            id: p.id,
            text: shown(&p.text),
        };
        let task = |e: &bunshn_protocol::PlanEntry| Task {
            text: e.content.clone(),
            state: match e.status {
                PlanStatus::Pending => TaskState::Pending,
                PlanStatus::InProgress => TaskState::Active,
                PlanStatus::Completed => TaskState::Done,
            },
        };
        Some(Chat {
            key: key(to),
            thread_id: t.map_or(String::new(), |t| t.id.0.clone()),
            title: self.state.title(to),
            setup: match starting {
                Some(_) => None,
                None => self.state.shown_setup(),
            },
            runs: self.state.runs(),
            project: project.map_or(String::new(), |p| p.name.clone()),
            branch: branch.cloned().unwrap_or_default(),
            status,
            refilled: self.state.refilled,
            first: log.earlier.filter(|_| self.online()),
            items,
            error: self.error.clone(),
            hold: self.hold.clone(),
            // A turn cut short leaves its calls unfinished: no subagent outlives the turn.
            agents: if status == Status::Idle {
                Vec::new()
            } else {
                live.subagents()
            },
            tasks: live.open_plan().iter().map(task).collect(),
            queued: self.state.queued.iter().filter(waits).map(queued).collect(),
            used: live.used(),
            changes: live
                .turns
                .iter()
                .filter(|t| changes(t) && !t.reverted)
                .count() as u32,
            files: self.state.attached(to),
            waits: match self.state.still_waits(to) {
                Some(_) if self.state.conn == Link::Online => "Goes when the files are there",
                Some(_) => "Goes when your computer is back",
                None => "",
            }
            .to_owned(),
            missing: t.is_some_and(|t| !part && self.is_missing(&t.id, log)),
            part: at.part,
            newer: at.newer,
            spot: spot.unwrap_or_default(),
            went: self.state.around.went,
        })
    }

    /// How long the open thread has worked on the last message, "" when it does not work.
    pub fn working(&self) -> String {
        let status = self.state.open_thread().map(|t| t.status.into());
        match self.state.log().map_or(0, |log| log.since) {
            _ if status != Some(Status::Working) => String::new(),
            0 => "Working".to_owned(),
            since => format!("Working for {}", fmt_secs((now_ms() - since).max(0) / 1000)),
        }
    }
}

/// The turn has ended, and there are files to look at.
pub(crate) fn changes(t: &TurnInfo) -> bool {
    t.finished_at.is_some() && t.has_checkpoint && t.files_changed > 0
}

/// What the `n`-th turn changed (from 1), and whether it was rewound.
fn changed(log: &Log, n: usize) -> Option<(Item, bool)> {
    let t = log.turns.get(n.checked_sub(1)?).filter(|t| changes(t))?;
    let item = Item::Changed {
        turn_id: t.turn_id.0.clone(),
        title: format!("Turn {n}"),
        files: t.files_changed,
        additions: t.additions,
        deletions: t.deletions,
    };
    Some((item, t.reverted))
}

/// A user's message as read: the names of its files instead of the block that lists their paths,
/// then the words.
pub(crate) fn shown(text: &str) -> String {
    // A sub-thread's report stands as its heading where only a line fits.
    if let Some(report) = ChildReport::parse(text) {
        return report.heading();
    }
    let (paths, words) = bunshn_protocol::split_attachments(text);
    if paths.is_empty() {
        return text.to_owned();
    }
    let name = |p: &&str| p.rsplit(['/', '\\']).next().unwrap_or_default().to_owned();
    let names: Vec<_> = paths.iter().map(name).collect();
    let files = format!("\u{1f4ce} {}", names.join(", "));
    match &*words {
        "" => files,
        words => format!("{files} {words}"),
    }
}

impl State {
    /// What `log`'s agent asks. What is kept of it does not say all that a yes would allow.
    fn ask_in(&self, a: &Approval, log: &Log) -> Ask {
        Ask {
            closed: log.is_old(&a.approval_id),
            ..self.ask(a)
        }
    }

    /// A row of the open chat, unless something else on screen shows it.
    pub fn item(&self, row: &Row, log: &Log) -> Option<Item> {
        Some(match row {
            Row::User(text) | Row::Steer(text) => match ChildReport::parse(text) {
                Some(report) => {
                    let reply = model::blocks(report.reply.unwrap_or_default());
                    let r = model::refs(&reply.join("\n\n"));
                    let id = ThreadId(report.id.to_owned());
                    Item::Report {
                        heading: report.heading(),
                        ok: report.ok,
                        text: r.text,
                        images: r.images,
                        files: r.files,
                        thread_id: self.thread(&id).map(|t| t.id.0.clone()),
                    }
                }
                None => {
                    let (files, text) = attach::sent_files(text);
                    Item::User { text, files }
                }
            },
            Row::Assistant(text) => match model::html(text) {
                Some(src) => Item::Html {
                    src: src.to_owned(),
                },
                None => {
                    let r = model::refs(text);
                    Item::Assistant {
                        text: r.text,
                        images: r.images,
                        files: r.files,
                    }
                }
            },
            Row::Diagram { src, .. } => Item::Diagram { src: src.clone() },
            Row::Note(text) => Item::Note { text: text.clone() },
            Row::Memo(id) => {
                let open = self.open.as_ref().and_then(|to| self.project_of(to));
                let project = self.projects.iter().find(|p| Some(&p.id) == open);
                let agent = match &self.open {
                    Some(MessageTo::Thread(id)) => self.thread(id).map(|t| t.provider),
                    _ => None,
                };
                Item::Memo {
                    memo: self.memo(
                        log.memos.iter().find(|c| c.id == *id)?,
                        project.map_or("", |p| &p.name),
                        agent,
                    ),
                }
            }
            Row::Step(s) => {
                let asked = |a: &Approval| a.call_id.as_ref() == Some(&s.call_id);
                if s.on_card || log.asks.iter().any(asked) {
                    return None;
                }
                Item::Step {
                    id: s.call_id.clone(),
                    verb: s.verb().to_owned(),
                    target: s.target.clone(),
                    failed: s.ok == Some(false),
                }
            }
            Row::Thought(t) => Item::Thought {
                heading: t.heading(),
                text: t.text.trim().to_owned(),
            },
            Row::Kid(id) => Item::SubThread {
                card: self.card(id)?,
            },
        })
    }

    pub fn turn_time(&self, id: &ThreadId) -> String {
        let (Some(t), Some(log)) = (self.thread(id), self.logs.get(id)) else {
            return String::new();
        };
        log.when(Status::from(t.status) != Status::Idle, now_ms())
    }

    fn card(&self, id: &ThreadId) -> Option<Card> {
        let t = self.thread(id)?;
        let log = self.logs.get(id);
        let status: Status = t.status.into();
        let ask = log.and_then(|log| log.asks.first());
        let ask = ask.filter(|_| status == Status::NeedsYou);
        let failed = status == Status::Idle && log.is_some_and(|log| log.failed.is_some());
        let (line, question) = match log {
            Some(log) if status != Status::NeedsYou => log.outcome(status == Status::Working),
            _ => Default::default(),
        };
        let replied = !line.is_empty() || !question.is_empty();
        let (below, asking) = self.below(id);
        Some(Card {
            thread_id: id.0.clone(),
            title: t.title.clone(),
            status,
            failed,
            done: asking == 0 && (replied || log.is_some_and(Log::went_well)),
            when: self.turn_time(id),
            asked: log.map_or(String::new(), Log::asked),
            steps: log.map_or(String::new(), |log| run_summary(&log.done())),
            line,
            question,
            ask: ask.and_then(|a| Some(self.ask_in(a, log?))),
            below,
            asking,
        })
    }

    /// What an agent asks, with the answers begun to it.
    pub fn ask(&self, a: &Approval) -> Ask {
        let mut ask = Ask::new(a, &self.place(&a.thread_id));
        let to = MessageTo::Answer(a.thread_id.clone(), a.approval_id.clone());
        let begun = self.unsent.get(&to).map(answers_in).unwrap_or_default();
        ask.fill(begun);
        ask.filled = self.filled;
        ask
    }
}

impl Ask {
    pub fn fill(&mut self, begun: Vec<HalfAnswer>) {
        if self.questions.is_empty() {
            self.instead = begun.first().map_or(String::new(), |h| h.typed.clone());
        }
        for (q, half) in self.questions.iter_mut().zip(begun) {
            (q.picked, q.typed) = (half.picks, half.typed);
        }
    }

    pub fn new(a: &Approval, at: &Place) -> Self {
        let label = |id: &str| at.label(id);
        let permit = match a.questions.is_empty() {
            true => permit(&a.tool_name, &a.input_summary, &a.input_json, &label),
            // They say what they ask.
            false => Permit::default(),
        };
        let question = |q: &bunshn_protocol::Question| Question {
            text: q.question.clone(),
            options: q.options.iter().map(choice).collect(),
            multi: q.multi_select,
            other: q.allow_other || q.options.is_empty(),
            picked: Vec::new(),
            typed: String::new(),
        };
        Ask {
            closed: false,
            id: a.approval_id.0.clone(),
            lines: lines(&permit, at.root()),
            title: permit.title,
            keys: permit.keys,
            questions: a.questions.iter().map(question).collect(),
            instead: String::new(),
            filled: 0,
        }
    }
}

fn choice(o: &bunshn_protocol::QuestionOption) -> Choice {
    Choice {
        label: o.label.clone(),
        about: o.description.clone(),
    }
}

/// The keys typed for a permission, each with its name; those left empty stay out.
pub fn keys(a: &Approval, typed: Vec<String>) -> Vec<(String, Secret)> {
    let names = permit(&a.tool_name, "", &a.input_json, &str::to_owned).keys;
    let typed = typed.iter().map(|t| Secret(t.trim().to_owned()));
    let all = names.into_iter().zip(typed);
    all.filter(|(_, key)| !key.0.is_empty()).collect()
}

/// Whether what a permission allows is one line: a command, say, that does not go on in another.
pub fn one_line(a: &Approval) -> bool {
    let p = permit(
        &a.tool_name,
        &a.input_summary,
        &a.input_json,
        &str::to_owned,
    );
    p.texts.iter().map(|t| t.lines.len()).sum::<usize>() <= 1
}

/// Whether a permission may put a new text in the place of a whole file, or of a cell: what goes is
/// not shown. So it is for an input that cannot be read.
pub fn replaces(a: &Approval) -> bool {
    let input = serde_json::from_str::<serde_json::Value>(&a.input_json);
    input.map_or(true, |v| {
        ["content", "new_source"].iter().any(|k| v.get(k).is_some())
    })
}

/// Whether a permission is to change a file without a word of how.
pub fn unsaid(a: &Approval) -> bool {
    let p = permit(&a.tool_name, "", &a.input_json, &str::to_owned);
    let unsaid = |t: &Text| t.kind == TextKind::File && t.lines.is_empty();
    p.texts.iter().any(unsaid)
}

/// What a permission allows, line by line. What is short comes first, so that no long text
/// pushes it out of sight.
fn lines(p: &Permit, root: &str) -> Vec<AskLine> {
    /// Characters in a line: a longer one goes on in the next, so that none is slow to draw.
    const MOST: usize = 2000;
    let mut out = Vec::new();
    let mut add = |kind, text: &str| {
        let mut rest = text;
        while let Some((end, _)) = rest.char_indices().nth(MOST) {
            let text = rest[..end].to_owned();
            out.push(AskLine { text, kind });
            rest = &rest[end..];
        }
        let text = rest.to_owned();
        out.push(AskLine { text, kind });
    };
    // A prompt without a title gives its first line as one.
    let same = |t: &Text| t.lines.first().is_some_and(|(_, l)| *l == p.target);
    if !p.target.is_empty() && !p.texts.iter().any(same) {
        add(LineKind::Prose, &p.target);
    }
    for (name, value) in &p.short {
        add(LineKind::Prose, &format!("{name}: {value}"));
    }
    let folder = p.cwd.as_deref().unwrap_or(root);
    if p.glyph == "terminal" && !folder.is_empty() {
        add(LineKind::Name, folder);
    }
    for t in &p.texts {
        let (name, kind) = match t.kind {
            TextKind::Prose => (t.name.clone(), LineKind::Prose),
            TextKind::Code => (t.name.clone(), LineKind::Code),
            TextKind::File => (shorten(&t.name, root), LineKind::Code),
        };
        if !name.is_empty() {
            add(LineKind::Name, &name);
        }
        let marked = t.lines.iter().any(|(mark, _)| *mark != ' ');
        for (mark, line) in &t.lines {
            match marked {
                true => add(kind, &format!("{mark} {line}")),
                false => add(kind, line),
            }
        }
    }
    out
}

/// The answers to an agent's questions: for each what was picked, and the text typed instead of a
/// pick or, where more than one may be picked, added to them.
pub fn answers(a: &Approval, picked: Vec<Vec<String>>, typed: &[String]) -> Vec<Vec<String>> {
    let mut out = picked;
    out.resize(a.questions.len(), Vec::new());
    for ((q, its), text) in a.questions.iter().zip(&mut out).zip(typed) {
        if !text.trim().is_empty() {
            if !q.multi_select {
                its.clear();
            }
            its.push(text.trim().to_owned());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{project, thread, tid};
    use bunshn_protocol::ApprovalId;
    use serde_json::{Value, json};

    fn ask(tool: &str, summary: &str, input: Value) -> Ask {
        let a = Approval {
            approval_id: ApprovalId("ap".into()),
            thread_id: tid("t"),
            call_id: None,
            tool_name: tool.into(),
            input_summary: summary.into(),
            input_json: input.to_string(),
            questions: vec![],
        };
        let at = Place {
            id: &tid("t"),
            projects: &[project("p", "shop")],
            threads: &[thread("t", "p", 0)],
        };
        Ask::new(&a, &at)
    }

    /// The title and the lines, names in brackets.
    fn said(ask: Ask) -> Vec<String> {
        let line = |l: AskLine| match l.kind {
            LineKind::Name => format!("[{}]", l.text),
            _ => l.text,
        };
        let lines = ask.lines.into_iter().map(line);
        std::iter::once(ask.title).chain(lines).collect()
    }

    #[test]
    fn a_permission_says_all_that_it_allows() {
        // A command as it runs, with its folder and what does not show.
        let command = json!({"command": "cd /shop && make\n\nrm -r /shop-old \u{202e}x"});
        let shown = [
            "Run command?",
            "[/shop]",
            "$ cd /shop && make",
            "  ",
            "  rm -r /shop-old \\u{202e}x",
        ];
        assert_eq!(said(ask("Bash", "cd /shop …", command)), shown);
        let there = json!({"command": "ls", "cwd": "/tmp", "description": "Look"});
        let shown = ["Run command?", "description: Look", "[/tmp]", "$ ls"];
        assert_eq!(said(ask("Bash", "ls", there)), shown);
        let edit = json!({
            "file_path": "/shop/src/a.rs", "old_string": "a", "new_string": "b\n++ c",
        });
        let shown = ["Edit file?", "[src/a.rs]", "- a", "+ b", "+ ++ c"];
        assert_eq!(said(ask("Edit", "/shop/src/a.rs", edit)), shown);
        let spawn = json!({"prompt": "Do it\nnow", "harness": "codex"});
        let shown = [
            "Start a sub-thread?",
            "Harness: codex",
            "[Prompt]",
            "Do it",
            "now",
        ];
        assert_eq!(said(ask("bunshn__spawn_thread", "", spawn)), shown);
        assert_eq!(said(ask("Zoom", "in", Value::Null)), ["Use Zoom?", "in"]);
    }

    #[test]
    fn a_long_permission_is_not_cut() {
        let many = "x\n".repeat(5000);
        let lines = ask("Write", "", json!({"content": many})).lines;
        assert_eq!(lines.len(), 5000);
        // One long line goes on in the next ones.
        let wide = "é".repeat(4000) + "end";
        let lines = ask("Zoom", "", json!({"level": wide})).lines;
        let (name, parts) = lines.split_first().unwrap();
        assert_eq!((&*name.text, parts.len()), ("level", 3));
        let parts: String = parts.iter().map(|l| &*l.text).collect();
        assert_eq!(parts, wide);
    }
}

#[cfg(test)]
mod run_tests {
    use super::*;

    fn step(icon: &str, target: &str, running: bool) -> Shown {
        let act = Act {
            id: target.into(),
            icon: icon.into(),
            verb: "Ran".into(),
            target: target.into(),
            failed: false,
            running,
        };
        Shown {
            key: target.into(),
            item: Item::Run {
                summary: String::new(),
                acts: vec![act],
            },
            undone: false,
            said: None,
        }
    }

    #[test]
    fn steps_in_a_row_are_one_run_that_counts_the_finished_ones() {
        let note = Shown {
            key: "n".into(),
            item: Item::Note { text: "n".into() },
            undone: false,
            said: None,
        };
        let mut items = Vec::new();
        for next in [
            step("file-text", "a", false),
            step("terminal", "b", false),
            step("terminal", "c", true),
            note,
            step("terminal", "d", true),
        ] {
            push(&mut items, next);
        }
        sum_up(&mut items);
        let runs: Vec<_> = items
            .iter()
            .map(|s| match &s.item {
                Item::Run { summary, acts } => (s.key.as_str(), summary.as_str(), acts.len()),
                _ => (s.key.as_str(), "-", 0),
            })
            .collect();
        assert_eq!(
            runs,
            [
                ("a", "Ran 1 command, read 1 file", 3),
                ("n", "-", 0),
                ("d", "", 1)
            ]
        );
    }
}
