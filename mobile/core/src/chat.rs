//! What the chat screen draws.

use bunshn_client::asks;
use bunshn_client::choices::{harness_name, sign_in_command};
use bunshn_client::review::brief;
use bunshn_client::unsent::answers_in;
use bunshn_client::words::{
    PROJECT_ASK, Permit, Text, TextKind, allow_word, error_text, keys_note, may_always, may_load,
    permit, plain_error, shorten,
};
use bunshn_client::workers::{asker, folds, is_worker};
use bunshn_protocol::{
    Approval, ChildReport, HalfAnswer, MessageTo, QueuedPrompt, Role, Secret, Thread, ThreadOrigin,
    TurnInfo, Workspace,
};

use crate::allowed::{Lasting, lasting};
use crate::attach::{self, Attached};
use crate::beyond::{self, Over};
use crate::log::{Log, Place, Row};
use crate::memory::MemoInfo;
use crate::model::{self, State};
use crate::places::Spot;
use crate::remarks::{Remark, apart};
use crate::reports::{ReportCard, WholeReport, newest, report_key};
use crate::runs::CommandIs;
use crate::setup::{Runs, Setup};
use crate::turns;
use crate::usage::Used;
use crate::widgets::Widget;
use crate::work::{Worker, WorkerState};
use crate::{Hold, Inner, Link, Status, key};

/// How much of a turn is open by itself, with the desktop's names. The user can open or fold any
/// turn and line in all three (`Core::fold`).
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Detail {
    /// Every step.
    ShowAll,
    /// What the agent says, with one line for its steps. A turn folds when it ends.
    Summarised,
    /// Only the answer.
    Minimal,
}

/// `retry.rs, 2 more +52 \u{2212}3`: a part of the line that says what was done.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct LinePart {
    pub icon: String,
    pub name: String,
    /// `name` is a file, a command or what was searched for.
    pub code: bool,
    /// "2 more", or "".
    pub more: String,
    /// "+52", or "".
    pub plus: String,
    pub minus: String,
    /// `name` failed or was denied: red, and the last to be cut short.
    pub bad: bool,
}

/// One item of the open thread.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Item {
    User {
        text: String,
        files: Vec<Attached>,
        /// Comments on lines of code that came with it.
        remarks: Vec<Remark>,
    },
    /// Markdown, and what it points to: `Core::image` loads an image that is not a web
    /// address, `Core::file` a file.
    Assistant {
        text: String,
        images: Vec<String>,
        files: Vec<String>,
        /// Said along the way of a turn that is over: grey.
        past: bool,
        /// Still being written: its code cannot be run yet.
        live: bool,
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
    /// An answer that the main agent passed on to a sub-thread, in one line.
    PassedOn {
        text: String,
        /// The sub-thread, if it is still there.
        thread_id: Option<String>,
    },
    /// What an agent did with a note of the memory.
    Memo {
        memo: MemoInfo,
    },
    /// A sub-thread's report, which came as a prompt.
    Report {
        card: ReportCard,
    },
    /// Right under the card of a report that is open.
    ReportBody {
        body: WholeReport,
    },
    /// A message of the user that the server does not have yet.
    Waiting {
        /// For `Core::take_back`.
        id: String,
        text: String,
        files: Vec<Attached>,
        /// Why it is not there yet, "" while it is just on its way.
        line: String,
        /// It never left: it can be taken back.
        take_back: bool,
    },
    /// "Worked for 6m 12s": opens and folds its turn (`Core::fold`).
    Turn {
        text: String,
        /// The turn itself failed or was stopped: red.
        bad: bool,
        /// Why it failed, "" if there is no more to say.
        why: String,
        open: bool,
        /// It hides something.
        folds: bool,
    },
    /// What was done, in one line that opens to its steps (`Core::fold`).
    Line {
        parts: Vec<LinePart>,
        open: bool,
        /// It is what was done for the words right above it.
        under: bool,
    },
    /// A step or thought of an opened line. What is not there is "".
    Step {
        /// `Core::step(id)` has what went in and came back.
        id: String,
        /// A thought opens to this.
        text: String,
        icon: String,
        name: String,
        /// As in `LinePart`.
        code: bool,
        /// Where it searched.
        scope: String,
        plus: String,
        minus: String,
        /// "exit 101".
        exit: String,
        time: String,
        /// The user allowed it.
        allowed: bool,
        bad: bool,
    },
    /// A question that the user has answered (`yes`) or declined.
    Answered {
        /// `Core::step(step)` has the answers, unless it is "".
        step: String,
        question: String,
        yes: bool,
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
        /// An agent is writing it now.
        written: bool,
    },
    /// What was started one after another: sub-threads, helpers and commands.
    Workers {
        rows: Vec<Worker>,
    },
    /// A fork or a side chat: no work of this chat.
    Beside {
        is: Branch,
        thread_id: String,
        title: String,
        status: Status,
        ask: Option<Ask>,
        /// As in `Worker`.
        below: String,
        asking: u32,
    },
    Asks {
        ask: Ask,
    },
    /// The last turn did not end well. With a `why`, in plain words, it failed: `said` is what
    /// the agent's program said, and `Core::try_again` goes on. Without, it was stopped, and its
    /// message can be sent again: `Core::retry`.
    Again {
        why: String,
        said: String,
    },
}

/// What a thread is to the one above it.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Branch {
    SubThread,
    Fork,
    Side,
}

impl Branch {
    pub fn of(t: &Thread) -> Self {
        match t.origin {
            Some(ThreadOrigin::Fork) => Self::Fork,
            Some(ThreadOrigin::Side) => Self::Side,
            _ => Self::SubThread,
        }
    }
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
    /// Whether the yes can be for good (`Answer::Always`).
    pub always: bool,
    /// For what, and until the user takes it back. If empty, `always` is as long as it says.
    pub lasts: Vec<Lasting>,
    /// An agent wants more than it has itself: drawn in place of `lines`.
    pub beyond: Option<Over>,
    /// It is whether a project's own settings are loaded: the answers have other names, and a no
    /// sends the prompt all the same.
    pub settings: bool,
    /// Whether those can be loaded at all.
    pub loads: bool,
    /// What the yes is called.
    pub allow: String,
    /// The names of the keys that the user enters with a yes (`Core::allow_with_keys`).
    pub keys: Vec<String>,
    /// Stands under them.
    pub keys_note: String,
    pub questions: Vec<Question>,
    /// This is what was kept of it, so it cannot be answered.
    pub closed: bool,
    /// What is typed under a permission, to say with a no (`Core::deny`).
    pub instead: String,
    /// Goes up when `questions` or `instead` have what was not filled in here (`Core::fill`).
    pub filled: u32,
    /// Of a permission: what the agent wrote last before it asked, "" if nothing. It is the
    /// agent's word, to be shown as such and as plain text.
    pub says: String,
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
    /// The agent of this chat, when nobody is signed in to it: its name, else "". `sign_in`: the
    /// words that sign in to it on the computer.
    pub signed_out: String,
    pub sign_in: String,
    /// What was said, in any chat, waits for this.
    pub hold: Option<Hold>,
    /// The agent's plan while some of it is left.
    pub plan: Option<Widget>,
    /// Messages that wait for the end of the turn, oldest first.
    pub queued: Vec<Queued>,
    /// What it has used so far.
    pub used: Option<Used>,
    /// How many turns changed files and were not rewound. While there is one, `Core::changes` has
    /// what the whole thread changed.
    pub changes: u32,
    /// What is attached to the message in the box, on any device.
    pub files: Vec<Attached>,
    /// The comments that go with the message in the box: `Core::drop_remark` takes one out.
    pub remarks: Vec<Remark>,
    /// The message in the box goes by itself once this is over, "" if it does not.
    /// `Core::hold_back` keeps it.
    pub waits: String,
    /// The computer is away, and this phone keeps nothing of the chat.
    pub missing: bool,
    /// It is a helper's, to read only: its row.
    pub helper: Option<Worker>,
    /// A message can be sent without a connection: it waits.
    pub sends_offline: bool,
}

/// A message that waits. `Core::unqueue` takes it back.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Queued {
    pub id: i64,
    pub text: String,
}

/// It has a card of its own, with an amber edge.
fn asks(rows: &[Worker]) -> bool {
    let questions = |a: &Ask| !a.questions.is_empty();
    rows.iter().any(|w| w.ask.as_ref().is_some_and(questions))
}

/// Adds `next`; workers in a row share a frame.
fn push(items: &mut Vec<Shown>, mut next: Shown) {
    if let Some(last) = items.last_mut()
        && last.undone == next.undone
        && let Item::Workers { rows } = &mut last.item
        && let Item::Workers { rows: more } = &mut next.item
        && !asks(rows)
        && !asks(more)
    {
        rows.append(more);
        return;
    }
    items.push(next);
}

/// The older ones of a block that ended well fold, unless one waits for a word of the user.
fn fold(items: &mut [Shown]) {
    for shown in items {
        if let Item::Workers { rows } = &mut shown.item {
            let over = |w: &Worker| matches!(w.state, WorkerState::Done | WorkerState::Stopped);
            let may = rows.iter().map(|w| over(w) && w.question.is_empty());
            let folds = folds(&may.collect::<Vec<_>>());
            rows.iter_mut().zip(folds).for_each(|(w, f)| w.folds = f);
        }
    }
}

impl Inner {
    /// The open chat, with as much of the agent's work open as `detail` says.
    pub fn chat(&self, detail: Detail) -> Option<Chat> {
        if self.state.helpers.shown() {
            return self.helper_chat(detail);
        }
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
        let starting = self.starting(to);
        // The first message of a new thread is kept, and not answered yet.
        let first = self.first_waits(to);
        let waiting = self.waiting_items(to);
        let status = match (t, starting) {
            (Some(t), _) => t.status.into(),
            (None, Some(_)) => Status::Working,
            (None, None) if first && self.online() => Status::Working,
            (None, None) => Status::Idle,
        };
        let idle = turns::idle(t.map(|t| t.status));
        let its = turns::Chat {
            log,
            detail,
            part: at.part,
            cut: at.newer.is_some(),
            idle,
            sought: at.row,
            numbers: turns::numbers(log),
            reports: newest(log),
            folds: self.state.log().map(|log| &log.folds),
            helper: None,
        };
        let mut items = self.laid_out(&its);
        // The card of a failed turn says why: not its head too.
        if idle && log.failed.as_ref().is_some_and(|e| e != "interrupted") {
            let mut heads = items.iter_mut().rev().filter_map(|i| match &mut i.item {
                Item::Turn { why, .. } => Some(why),
                _ => None,
            });
            if let Some(why) = heads.next() {
                why.clear();
            }
        }
        let mut last = |key, item| items.push(Shown::plain(key, item));
        if let Some(u) = starting.filter(|_| !part) {
            let (text, remarks) = apart(&u.text);
            let item = Item::User {
                text,
                remarks,
                files: u.files.iter().cloned().map(attach::there).collect(),
            };
            last(its.numbered(its.numbers[log.rows.len()]), item);
        }
        let none_waits = waiting.is_empty();
        if !part {
            waiting.into_iter().for_each(|w| last(w.key, w.item));
        }
        // A usage limit has a card of its own, and may go on by itself.
        let limited = (to.thread()).is_some_and(|id| self.state.limits.contains_key(id));
        if let Some(e) = &log.failed
            && !limited
            && idle
            && log.last_said().is_some()
        {
            let (why, said) = match e.as_str() {
                "interrupted" => Default::default(),
                e => (plain_error(e), error_text(e)),
            };
            last("again".to_owned(), Item::Again { why, said });
        }
        fold(&mut items);
        let spot = at.row.map(|i| match &log.rows[i] {
            Row::User(text) if ChildReport::parse(text).is_some() => {
                let users = log.rows[..=i].iter().filter(|r| matches!(r, Row::User(_)));
                report_key(log.users_before + users.count())
            }
            _ => its.numbered(its.numbers[i]),
        });
        let spot = spot.filter(|key| items.iter().any(|i| i.key == *key));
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
        Some(Chat {
            key: key(to),
            thread_id: t.map_or(String::new(), |t| t.id.0.clone()),
            title: self.state.title(to),
            setup: match starting {
                None if !first => self.state.shown_setup(),
                _ => None,
            },
            runs: self.state.runs(),
            project: project.map_or(String::new(), |p| p.name.clone()),
            branch: branch.cloned().unwrap_or_default(),
            status,
            refilled: self.state.refilled,
            first: log.earlier.filter(|_| self.online()),
            items,
            error: self.error.clone(),
            signed_out: (self.state.open.as_ref())
                .and_then(|to| self.state.signed_out(to))
                .map_or_else(String::new, |p| harness_name(p).to_owned()),
            sign_in: (self.state.open.as_ref())
                .and_then(|to| self.state.signed_out(to))
                .map_or_else(String::new, sign_in_command),
            hold: self.hold.clone(),
            plan: self.plan(),
            queued: self.state.queued.iter().filter(waits).map(queued).collect(),
            used: live.used(),
            changes: live
                .turns
                .iter()
                .filter(|t| changes(t) && !t.reverted)
                .count() as u32,
            files: self.state.attached(to),
            remarks: self.state.remarks(to),
            waits: match self.state.still_waits(to) {
                Some(_) if self.state.conn == Link::Online => "Goes when the files are there",
                Some(_) => "Goes when your computer is back",
                None => "",
            }
            .to_owned(),
            missing: none_waits && t.is_some_and(|t| !part && self.is_missing(&t.id, log)),
            helper: None,
            sends_offline: self.outbox.takes(&self.computer),
            part: at.part,
            newer: at.newer,
            spot: spot.unwrap_or_default(),
            went: self.state.around.went,
        })
    }

    /// The turns of a chat: the message that began each, and what it shows.
    pub fn laid_out(&self, its: &turns::Chat) -> Vec<Shown> {
        let log = its.log;
        let mut items = Vec::new();
        let stretches = log.stretches();
        for (i, turn) in stretches.iter().enumerate() {
            let first = log.rows.get(turn.rows.start);
            let at = (turn.rows.start, turn.n);
            if let Some(Row::User(text)) = first
                && its.helper.is_none()
                && let Some(report) = ChildReport::parse(text)
            {
                let undone = log.turn(turn.n).is_some_and(|t| t.reverted);
                for shown in self.state.report(&report, at, log, &its.reports) {
                    push(&mut items, Shown { undone, ..shown });
                }
            } else if let Some(row @ Row::User(_)) = first
                && let Some(item) = self.state.item(row, log)
            {
                let info = log.turn(turn.n);
                let undone = info.is_some_and(|t| t.reverted);
                let shown = Shown {
                    key: its.numbered(its.numbers[turn.rows.start]),
                    item,
                    undone,
                    said: (its.idle && its.helper.is_none()).then(|| Said {
                        nth: turn.n as u32 - 1,
                        edit: its.part == 0
                            && info.is_some_and(|t| t.has_checkpoint && !t.reverted),
                    }),
                };
                push(&mut items, shown);
            }
            let rest = self.turn(its, turn, i + 1 == stretches.len());
            rest.into_iter().for_each(|next| push(&mut items, next));
        }
        items
    }
}

/// The turn has ended, and there are files to look at.
pub(crate) fn changes(t: &TurnInfo) -> bool {
    t.finished_at.is_some() && t.has_checkpoint && t.files_changed > 0
}

/// What the `n`-th turn changed (from 1).
pub(crate) fn changed(log: &Log, n: usize) -> Option<Item> {
    let t = log.turn(n).filter(|t| changes(t))?;
    Some(Item::Changed {
        turn_id: t.turn_id.0.clone(),
        title: format!("Turn {n}"),
        files: t.files_changed,
        additions: t.additions,
        deletions: t.deletions,
    })
}

/// A user's message as read: the names of its files instead of the block that lists their paths,
/// then the words.
pub(crate) fn shown(text: &str) -> String {
    // A sub-thread's report stands as its heading where only a line fits.
    if let Some(report) = ChildReport::parse(text) {
        return report.heading();
    }
    let (paths, words) = bunshn_protocol::split_attachments(text);
    let words = brief(&words);
    if paths.is_empty() {
        return words;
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
    pub fn ask_in(&self, a: &Approval, log: &Log) -> Ask {
        Ask {
            closed: log.is_old(&a.approval_id),
            ..self.ask(a)
        }
    }

    /// A row of the open chat, unless something else on screen shows it.
    pub fn item(&self, row: &Row, log: &Log) -> Option<Item> {
        Some(match row {
            Row::User(text) | Row::Steer(text) => {
                let (files, text) = match log.of_helper {
                    true => (Vec::new(), text.clone()),
                    false => attach::sent_files(text),
                };
                let (text, remarks) = apart(&text);
                Item::User {
                    text,
                    files,
                    remarks,
                }
            }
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
                        past: false,
                        live: false,
                    }
                }
            },
            Row::Diagram { src, .. } => Item::Diagram { src: src.clone() },
            Row::Note(text) => Item::Note { text: text.clone() },
            Row::PassedOn { to, line } => Item::PassedOn {
                text: line.clone(),
                thread_id: self.thread(to).map(|t| t.id.0.clone()),
            },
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
            Row::Answered(a) => turns::answer(a)?,
            // The line they are in says them.
            Row::Step(_) | Row::Thought(_) => return None,
            Row::Kid(id) => {
                let t = self.thread(id)?;
                if is_worker(t) {
                    let rows = vec![self.kid_worker(id)?];
                    return Some(Item::Workers { rows });
                }
                let (below, asking) = self.below(id);
                Item::Beside {
                    is: Branch::of(t),
                    thread_id: id.0.clone(),
                    title: t.title.clone(),
                    status: t.status.into(),
                    ask: self.kid_ask(t),
                    below,
                    asking,
                }
            }
        })
    }

    /// What an agent asks, with the answers begun to it.
    pub fn ask(&self, a: &Approval) -> Ask {
        let mut ask = Ask::new(a, &self.place(&a.thread_id));
        // An older server shows what the agent wrote, and does not know the answer.
        if !self.keeps_allowed {
            ask.lasts.clear();
        }
        let to = MessageTo::Answer(a.thread_id.clone(), a.approval_id.clone());
        let begun = self.unsent.get(&to).map(answers_in).unwrap_or_default();
        ask.fill(begun);
        ask.filled = self.filled;
        if a.questions.is_empty()
            && let Some(log) = self.logs.get(&a.thread_id)
        {
            let messages = log.rows.iter().filter_map(|r| match r {
                Row::User(text) => Some((Role::User, &**text)),
                Row::Assistant(text) => Some((Role::Assistant, &**text)),
                _ => None,
            });
            ask.says = asks::said(messages).unwrap_or_default();
        }
        ask
    }
}

impl Shown {
    pub fn plain(key: String, item: Item) -> Self {
        Shown {
            key,
            item,
            undone: false,
            said: None,
        }
    }
}

impl Question {
    /// As the agent asked it.
    pub fn asked(&self) -> bunshn_protocol::Question {
        let option = |o: &Choice| bunshn_protocol::QuestionOption {
            label: o.label.clone(),
            description: o.about.clone(),
        };
        bunshn_protocol::Question {
            header: String::new(),
            question: self.text.clone(),
            options: self.options.iter().map(option).collect(),
            multi_select: self.multi,
            allow_other: self.other,
        }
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
        let beyond = match a.questions.is_empty() {
            true => beyond::of(&a.tool_name, &a.input_json),
            false => None,
        };
        let its = beyond.as_ref().map_or(&permit.title, |b| &b.title);
        let title = match asker(&a.input_json) {
            Some(who) if !its.is_empty() => format!("{who} \u{b7} {its}"),
            _ => its.clone(),
        };
        Ask {
            closed: false,
            id: a.approval_id.0.clone(),
            lines: lines(&permit, at.root()),
            title,
            settings: a.tool_name == PROJECT_ASK,
            loads: may_load(&a.input_json),
            always: may_always(&a.tool_name, &a.input_json, false)
                && !beyond::asks_beyond(&a.tool_name, &a.input_json),
            lasts: lasting(&a.input_json, at.project()),
            beyond,
            allow: allow_word(&a.tool_name).to_owned(),
            keys: permit.keys,
            keys_note: keys_note(&a.tool_name).to_owned(),
            questions: a.questions.iter().map(question).collect(),
            instead: String::new(),
            filled: 0,
            says: String::new(),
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

    #[test]
    fn a_skill_is_allowed_once_from_here() {
        let card = json!({"always_allow": "Exactly this"});
        assert!(!ask("the project's /x", "", card).always);
        assert!(ask("Bash", "", json!({"command": "ls"})).always);
        let of = |tool| ask(tool, "", json!({"always_allow": "x", "Project": "shop"}));
        assert!(of(PROJECT_ASK).settings && !of(PROJECT_ASK).always);
        assert_eq!(of(PROJECT_ASK).title, "Load the settings of shop?");
        assert!(!of("the project's /x").settings);
        assert!(of(PROJECT_ASK).loads);
        assert!(!ask(PROJECT_ASK, "", json!({"cannot_load": "x"})).loads);
    }

    #[test]
    fn what_goes_beyond_is_a_card_with_no_yes_for_good() {
        let input = json!({
            "project": "shop", "harness": "codex", "model": null, "effort": "max",
            "beyond": [{"setting": "effort", "wanted": "max", "own": "low"}],
        });
        let asked = ask("update_project", "", input);
        assert!(!asked.always);
        assert_eq!(asked.title, "Run shop on more than this thread has?");
        assert_eq!(asked.beyond.unwrap().over[0].wanted, "Effort Max");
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
