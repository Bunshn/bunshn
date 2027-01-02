//! The Bunshn phone app without its screens: pairing, the connection, and the state the
//! screens draw. Android (Kotlin) and iOS (Swift) call it through UniFFI. The UI asks for
//! what to show (`threads`, `chat`) whenever `Listener::changed` says it moved on.

uniffi::setup_scaffolding!();

mod allowed;
mod aloud;
mod around;
mod ask;
mod attach;
mod automations;
mod beyond;
mod chat;
mod code;
mod computers;
mod diagram;
mod folders;
mod git;
mod helpers;
mod kept;
mod list;
mod live;
mod log;
mod memory;
mod model;
mod net;
mod news;
mod observe;
mod pads;
mod places;
mod play;
mod quick;
mod remarks;
mod reports;
mod review;
mod runs;
mod scan;
mod search;
mod settings;
mod setup;
mod skills;
mod start;
mod strip;
mod today;
mod turns;
mod unsent;
mod update;
mod usage;
mod waiting;
mod watch;
mod widgets;
mod work;

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use attach::{At, Picked};
use bunshn_client::aloud::VOICE;
use bunshn_client::asks::Asked;
use bunshn_client::here::{Here, Opened, Store, Text};
use bunshn_client::nav::Nav;
use bunshn_client::outbox::Outbox;
use bunshn_client::server_update::{self, Act, Agreed, Choice, Known};
use bunshn_client::unsent::{all, answer as unsent_answer, both, message_request, unattached};
use bunshn_client::words::{REWRITE_CLEAN, REWRITE_CONCISE, REWRITE_PROMPT, signs_out};
use bunshn_client::workers::{Load, busy_deeper};
use bunshn_protocol::{
    AllowScope, Approval, ApprovalDecision, ApprovalId, ChildOf, Effort, EphemeralEvent, ErrorCode,
    Event, FileText, HalfAnswer, MAX_ATTACHMENTS, MAX_TRANSCRIBE_SAMPLES, MessageTo,
    PAIR_CODE_PREFIX, Pairing, ProjectId, ProtoError, Provider, QueuedPrompt, Reads, Request,
    Response, TerminalOf, Thread, ThreadId, ThreadStatus, Unsent, UpdateAsk, VoiceState,
};
use chat::{Chat, Detail};
use computers::{Computers, id as id_of};
use list::{ListRow, Menu};
use log::Row;
use model::{Diagram, DiagramKind, State};
use net::{Net, NetMsg};
use quick::QuickEnd;
use review::StepView;
use setup::{Completing, Learn, Offers, Part, Pick};
use watch::{Alert, Room, Tell, Told, Watch, watch_others};

/// Messages asked for at a time.
const PAGE: u32 = 100;
/// Why there is no answer to what was asked: it may have been done.
const LOST: &str = "Connection lost";
/// Why words are not written down when the phone has moved on.
const ELSEWHERE: &str = "That was said for another computer";

/// Implemented by the app. Called from background threads.
#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    /// Something `Core` shows has changed: read it again.
    fn changed(&self);
    /// Worth a notification, unless the open chat shows it (`Core::reach`). From any computer the phone is
    /// paired with. One that asks something is known by `Alert::key`; `Core::place` says where it
    /// goes.
    fn attention(&self, alert: Alert);
    /// What `computer` asks the user may have changed: `Core::review` says which notifications are
    /// to go, and what there is to say instead.
    fn waiting(&self, computer: String);
    /// `Core::glance` has changed.
    fn glance(&self);
    /// By how many minutes the phone's clock is ahead of UTC at `at`, Unix milliseconds. Asked
    /// while the core is locked.
    fn offset(&self, at: i64) -> i32;
    /// Whether the phone is on a network where data costs nothing.
    fn unmetered(&self) -> bool;
}

/// A computer the phone is paired with.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct ComputerInfo {
    /// For `Core::switch_to`, `rename_computer` and `forget`.
    pub id: String,
    pub name: String,
    /// Without the port.
    pub address: String,
    pub current: bool,
    pub link: Link,
    /// Of its Bunshn, "" while the app has not reached it.
    pub version: String,
}

/// The connection to the computer.
#[derive(uniffi::Enum, Debug, Clone, PartialEq, Default)]
pub enum Link {
    Unpaired,
    #[default]
    Connecting,
    Online,
    /// It is tried again and again. `why` is in technical words.
    Offline {
        why: String,
    },
    /// The computer has a newer Bunshn, which this app cannot talk to.
    OldApp,
    /// The Bunshn on the computer is too old for this app.
    OldComputer,
    /// The computer does not know this phone, or no longer: only pairing again helps.
    Unknown,
    /// Another Bunshn answers at its address: the phone may be on another network, or the computer
    /// has a new certificate and has to be paired again. It is tried again and again.
    Other,
}

/// What there is to say about updating the computer, and what can be done about it.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct UpdateNote {
    pub text: String,
    pub buttons: Vec<UpdateButton>,
    /// Ask the user about this one again: what it would stop has changed.
    pub ask_again: Option<UpdateButton>,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct UpdateButton {
    pub label: String,
    /// What the user has to agree to first.
    pub confirm: Option<String>,
    /// A page to open instead of asking the computer.
    pub url: Option<String>,
}

/// Why what was said is not written down yet. It is kept, and tried again.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Hold {
    /// The computer fetches its speech model, once.
    Download,
    Failed {
        why: String,
    },
}

#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Status {
    Idle,
    Working,
    NeedsYou,
}

impl From<ThreadStatus> for Status {
    fn from(s: ThreadStatus) -> Self {
        match s {
            ThreadStatus::Idle => Status::Idle,
            ThreadStatus::Working => Status::Working,
            ThreadStatus::NeedsYou => Status::NeedsYou,
        }
    }
}

/// One line of the thread list.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum ListItem {
    /// Heads the threads of a project. `id` is for `Core::new_thread` and
    /// `Core::project_folders`.
    Project {
        id: String,
        name: String,
        /// How many of its threads ask something.
        asking: u32,
    },
    /// A new thread, written but not sent: the start of its text. `key` is for
    /// `Core::open_unsent`.
    Unsent { key: String, text: String },
    Thread {
        id: String,
        title: String,
        status: Status,
        /// Since its last change: "52m".
        age: String,
        pinned: bool,
        /// The user is done with it.
        settled: bool,
        /// One of those that end the list.
        archived: bool,
        /// How many threads below it ask something.
        asking: u32,
        /// It has said something that the user has not looked at.
        unread: bool,
        /// Its last turn failed.
        failed: bool,
    },
    /// Heads the settled threads, which come after the rest.
    Settled,
    /// Heads the archived threads, which end the list.
    Archived,
}

/// An answer to a permission an agent asks for.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Answer {
    Once,
    /// Until the thread's harness session ends or the server restarts.
    Always,
    /// Until the user takes it back: one of `Ask::lasts`.
    InThread,
    InProject,
    Everywhere,
    No,
}

#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Picture {
    Pending,
    Ready { png: Vec<u8> },
    Failed { why: String },
}

/// What happens to dictated text before it reaches the composer.
#[derive(uniffi::Enum, Debug, Clone, Copy, PartialEq)]
pub enum Polish {
    /// The transcript as heard.
    Verbatim,
    Clean,
    /// Restructured into an instruction for an agent.
    Prompt,
    Concise,
    /// The user's own instruction.
    Custom,
}

impl Polish {
    /// The rewrite instruction; `None` keeps the transcript as is.
    fn instruction(self, custom: &str) -> Option<String> {
        Some(match self {
            Polish::Verbatim => return None,
            Polish::Clean => REWRITE_CLEAN.to_owned(),
            Polish::Prompt => REWRITE_PROMPT.to_owned(),
            Polish::Concise => REWRITE_CONCISE.to_owned(),
            Polish::Custom if custom.trim().is_empty() => return None,
            Polish::Custom => custom.trim().to_owned(),
        })
    }
}

/// A text file of the open thread's workspace.
#[derive(uniffi::Record, Debug)]
pub struct FileView {
    pub path: String,
    pub text: String,
    /// Only the start of a large file.
    pub truncated: bool,
}

/// Speech: mono 16-bit little-endian samples.
#[derive(uniffi::Record, Debug)]
pub struct Audio {
    pub rate: u32,
    pub pcm: Vec<u8>,
}

#[derive(uniffi::Error, Debug)]
pub enum CoreError {
    Failed {
        why: String,
    },
    /// The remote has commits that are not on the computer.
    Behind {
        why: String,
    },
}

impl FileView {
    fn of(f: FileText) -> Result<Self, CoreError> {
        match f.text {
            Some(text) => Ok(FileView {
                path: f.path,
                text,
                truncated: f.truncated,
            }),
            None => Err(failed("Not a text file")),
        }
    }
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (CoreError::Failed { why } | CoreError::Behind { why }) = self;
        f.write_str(why)
    }
}

fn failed(why: impl Into<String>) -> CoreError {
    CoreError::Failed { why: why.into() }
}

impl From<ProtoError> for CoreError {
    fn from(e: ProtoError) -> Self {
        failed(e.message)
    }
}

type Reply = Result<Response, ProtoError>;

/// What to do with a response when it arrives.
enum Pending {
    /// With the last event that was heard when it was asked for.
    Timeline(ThreadId, u64),
    /// The same for the last reply of a settled sub-thread (`Load::Reply`).
    LastReply(ThreadId, u64),
    /// The page before this message.
    Earlier(ThreadId, i64),
    Turns(ThreadId),
    /// What the helpers of a thread did last, and the steps of the open one, by its call.
    Helpers(ThreadId),
    Helper(ThreadId, String),
    Widgets,
    /// The totals of a thread, a page of its events (`true`: older ones), and one event.
    Figures(ThreadId),
    Events(ThreadId, Option<bunshn_protocol::EventCursor>),
    Event,
    /// A change of this widget.
    SetWidget(String),
    /// The newest page of a chat, and then its turns, for what the phone keeps. If one fails, that
    /// is not worth a word.
    Keep(ThreadId, u64),
    KeepTurns(ThreadId, u64, kept::Page),
    Sent(Unsent),
    /// A new thread that is made step by step, so that its switch is set before its first prompt.
    Starting(Box<start::Starting>),
    /// What was dictated on the home screen, and who waits to hear what came of it.
    Quick(Unsent, smol::channel::Sender<QuickEnd>),
    /// An answer to an agent, until the server has it. If it says no, the request may still wait.
    Answer(ThreadId, ApprovalId),
    /// A no that says what to do instead: that goes into the message box if the no does not arrive.
    Denied(Unsent, ApprovalId),
    /// An answer given in the sheet: the request comes back with this if it does not arrive.
    Below(Asked, Vec<HalfAnswer>),
    /// All that a thread asks, for the sheet.
    Read(ThreadId),
    /// A staged file, as the original or smaller.
    Upload(u64, bool),
    /// What a thread asks (`State::asked`).
    Asks(ThreadId),
    /// Whether a chat was last written to from here (`Live::checked`).
    Live(Box<live::Mine>),
    /// What there is to complete in a message box.
    Commands(ProjectId, Provider),
    /// Goes back into its box once this is done: it is taken out of the queue, or its turn undone.
    Unqueued(Unsent),
    /// What there is to choose from. If it fails, there is less.
    Offer(Request, Learn),
    /// The messages around one of a thread, and those behind one.
    Around(ThreadId, i64),
    Later(ThreadId, i64),
    /// The messages of a thread that have this text.
    Found(ThreadId, String),
    /// The commands of a thread, and what one of them (0: the desktop's terminal) has written.
    Runs(ThreadId),
    Output(ThreadId, u64),
    /// The pages of a scratchpad: which of those here it answers for, and which one could not be
    /// saved, and why.
    Pages(ThreadId, Vec<i64>, Option<(i64, String)>),
    /// A page that is saved.
    Page(ThreadId, i64),
    /// `Request::SendMessage`, with the number of the message.
    Message(String),
    /// A file of such a message: its number, and the file's.
    WaitingUpload(String, String),
    /// An `ask` waits for it.
    Reply(smol::channel::Sender<Reply>),
    Other,
}

#[derive(Default)]
struct Inner {
    state: State,
    net: Option<Net>,
    computers: Computers,
    /// The connections to the others, by the id of the computer.
    watches: HashMap<String, Watch>,
    /// Counts them.
    watched: u64,
    /// What was announced of what each computer asks, by its id.
    told: HashMap<String, Told>,
    /// What was sent from here to each computer, by its id, and what the app was last told of it.
    live: HashMap<String, live::Live>,
    shown: live::Glance,
    /// The id of the computer `net` is for.
    computer: String,
    /// Which connection `net` is; what an earlier one still says is not for the screen.
    conn: u64,
    /// The connection whose server announced that it answers `Request::ListSkills`.
    lists_skills: Option<u64>,
    /// The connection whose server announced `RunsScripts`.
    runs_scripts: Option<u64>,
    observed: observe::Observed,
    /// The connection whose server announced `TracksAutomations`.
    tracks_automations: Option<u64>,
    /// A pairing code is not swapped for a token yet.
    trying: bool,
    /// The computer just paired for the first time, until the user has named it.
    unnamed: Option<String>,
    /// This connection has had a new token.
    renewed: bool,
    /// What the computer said about updating it.
    update: Option<Known>,
    /// Counts the asks: an answer to an older one is dropped.
    asks: u64,
    /// What "Update now" stops changed after the user was shown it.
    ask_again: Option<Choice>,
    /// Of the computer, without the port.
    address: String,
    pending: HashMap<u64, Pending>,
    /// The request of the last `Core::try_again`.
    tried: u64,
    /// The chats whose text this connection was told to send, and the terminals whose output; `None`
    /// before it was.
    followed: Option<(Vec<ThreadId>, Vec<TerminalOf>)>,
    /// The chats whose working line shows what works below.
    work_open: bunshn_client::workers::Opened,
    /// The open chat is on the screen.
    looking: bool,
    /// The app is not on the screen at all: no text and no output has to come.
    hidden: bool,
    /// Counts the places that agents have shown.
    pointed: u32,
    /// `save` will run within a second.
    saving: bool,
    /// What no computer has yet, on the phone's own disk; `None` in tests.
    store: Option<Store>,
    /// The last list it was given, of all computers, and how many there were.
    here: (Here, u64),
    /// The messages that their servers do not have yet, of all computers (`waiting`).
    outbox: Outbox,
    waiting_version: u64,
    /// The last write of the list did not work.
    unwritten: bool,
    waiting_files: PathBuf,
    /// How the user reads on this phone.
    reads: Reads,
    reader: aloud::Reader,
    /// Who waits to hear what came of a message from the home screen, by its number.
    hearing: HashMap<String, smol::channel::Sender<QuickEnd>>,
    pair_error: String,
    error: String,
    hold: Option<Hold>,
    /// The phone has no network.
    down: Arc<AtomicBool>,
    /// What a notification has room for.
    room: Room,
    /// How diagrams are drawn.
    look: diagram::Look,
    /// What waits for a connection: dropped when there is one, which wakes it.
    until_online: Vec<smol::channel::Sender<()>>,
    /// The same for what is only asked, such as a search: nothing is lost with it.
    asks_wait: Vec<smol::channel::Sender<()>>,
    kept: kept::Kept,
    search: search::Search,
    day: today::Day,
}

impl Inner {
    /// Before `pairing` is saved: a computer that the phone did not have is to be named.
    fn note_new(&mut self, pairing: &Pairing) {
        let id = id_of(pairing);
        if self.computers.get(&id).is_none() {
            self.unnamed = Some(id);
        }
    }

    /// Leave the computer, and all that is on screen of it.
    fn disconnect(&mut self) {
        self.outbox.disconnected(&self.computer);
        self.stop_hearing();
        self.conn += 1;
        self.net = None;
        self.computer.clear();
        self.trying = false;
        self.renewed = false;
        self.address.clear();
        self.state = State::default();
        self.kept.close();
        self.pending.clear();
        self.followed = None;
        self.error.clear();
        self.hold = None;
        self.until_online.clear();
        self.asks_wait.clear();
        self.update = None;
        self.ask_again = None;
    }

    fn save_computers(&mut self, dir: &Path) {
        if let Err(e) = self.computers.save(dir) {
            self.pair_error = format!("Could not save the pairing: {e}");
        }
    }

    fn request(&mut self, req: Request, what: Pending) {
        if let Some(net) = &mut self.net {
            let id = net.send(req);
            self.pending.insert(id, what);
        }
    }

    fn open(&mut self, to: MessageTo) {
        self.state.show(to);
        self.work_open.leave();
        self.error.clear();
        self.load(false);
        self.read();
        self.list_helpers();
        self.see_widgets();
    }

    /// The user looks at the open chat: its thread is not unread any more, on their other devices
    /// too. Not while the app shows something else, or the phone is in a pocket (`Core::reading`).
    fn read(&mut self) {
        if let Some(MessageTo::Thread(id)) = &self.state.open
            && self.looking
            // Its new replies are not on the screen of a helper.
            && !self.state.helpers.shown()
            && self.state.conn == Link::Online
            && let Some(t) = self.state.threads.iter_mut().find(|t| t.id == *id)
            // Asked once; the computer's word follows.
            && t.unread_at.take().is_some()
        {
            let thread_id = id.clone();
            self.request(Request::MarkRead { thread_id }, Pending::Other);
        }
    }

    /// Get the chats of the open thread and its sub-threads: those that are not here yet, or, after
    /// a time without connection, `again` those that missed something. What this phone keeps of
    /// them is there at once. Of a settled sub-thread that is its last reply, until it is opened
    /// or works again. Those deeper down show only while they work or ask.
    fn load(&mut self, again: bool) {
        self.learn_model();
        self.see_places();
        let Some(MessageTo::Thread(open)) = self.state.open.clone() else {
            self.follow();
            return;
        };
        let kids = self.state.place(&open).kids().into_iter();
        let top = self.state.thread(&open);
        let deeper = top.map(|t| busy_deeper(t, &self.state.threads));
        let kids = kids.chain(deeper.into_iter().flatten());
        let mut ids: Vec<_> = kids.map(|k| k.id.clone()).collect();
        let more = self.unload(&open);
        ids.insert(0, open);
        ids.retain(|id| match self.state.logs.get(id) {
            _ if more && self.state.is_open(id) => true,
            // Streaming text is not sent again.
            Some(log) => {
                let more = log.brief && self.state.load(id) == Load::Page;
                again && !(log.current && self.state.idle(id)) || more && !self.asks_chat(id)
            }
            None => true,
        });
        // From now on they hear what happens.
        for id in &ids {
            self.state.logs.entry(id.clone()).or_default();
        }
        self.follow();
        ids.retain(|id| {
            let new = self.state.logs.get(id).is_some_and(|l| l.rows.is_empty());
            !(new && self.read_kept(id))
        });
        if !self.online() || self.kept.catching {
            return;
        }
        for thread_id in ids {
            self.ask_chat(thread_id);
        }
    }

    /// Have the computer send the text of the chats that are loaded and the output of the terminal
    /// that is looked at, and nothing of the others. Nothing at all while the app is `hidden`.
    fn follow(&mut self) {
        if self.state.conn != Link::Online {
            return;
        }
        let mut threads: Vec<_> = self.state.logs.keys().cloned().collect();
        threads.sort_by(|a, b| a.0.cmp(&b.0));
        let terminals = self.state.commands.follows();
        let wanted = match self.hidden {
            true => Default::default(),
            false => (threads, terminals),
        };
        if self.followed.as_ref() != Some(&wanted) {
            self.followed = Some(wanted.clone());
            let (threads, terminals) = wanted;
            self.request(Request::Follow { threads, terminals }, Pending::Other);
        }
    }

    fn turn_failed(&mut self, thread_id: &ThreadId, error: Option<&str>) {
        self.state.failed.insert(thread_id.clone());
        if error.is_some_and(signs_out)
            && let Some(provider) = self.state.thread(thread_id).map(|t| t.provider)
        {
            self.ask_account(provider);
        }
    }

    /// Which threads' last turn failed, all of them: what a new connection says.
    fn failed_turns(&mut self, all: Vec<bunshn_protocol::FailedTurn>) {
        self.state.failed.clear();
        self.state.why_failed.clear();
        // Whether an agent is signed out is asked once, however many of its threads say so.
        let mut signed_out = Vec::new();
        for f in all {
            self.state.failed.insert(f.thread_id.clone());
            if signs_out(&f.error)
                && let Some(provider) = self.state.thread(&f.thread_id).map(|t| t.provider)
                && !signed_out.contains(&provider)
            {
                signed_out.push(provider);
            }
            let (turn, why) = (f.turn_id.clone(), f.error.clone());
            self.state
                .on_log(&f.thread_id, |log, _| log.told_failure(turn, why));
            self.state
                .why_failed
                .insert(f.thread_id, (f.turn_id, f.error));
        }
        for provider in signed_out {
            self.ask_account(provider);
        }
    }

    fn ask_turns(&mut self, thread_id: ThreadId) {
        let turns = Request::GetTurns {
            thread_id: thread_id.clone(),
        };
        self.request(turns, Pending::Turns(thread_id));
    }

    /// Answer what an agent asks. It is gone from the screen at once; if the connection goes too,
    /// it comes back with the next one.
    /// `said`: what goes back into its sheet then.
    fn answer(
        &mut self,
        id: String,
        said: Vec<HalfAnswer>,
        req: impl FnOnce(ApprovalId, Approval) -> Request,
    ) {
        let id = ApprovalId(id);
        if self.state.conn != Link::Online {
            return;
        }
        if let Some((a, sheet)) = self.take_ask(&id) {
            let thread = a.thread_id.clone();
            let begun = MessageTo::Answer(thread.clone(), id.clone());
            let req = req(id.clone(), a);
            let what = match &req {
                _ if sheet => Pending::Below((thread, Some(id)), said),
                Request::AnswerApproval {
                    message: Some(text),
                    ..
                } => {
                    // The words are not on the card any more: they go with this.
                    self.state
                        .unsent
                        .insert(begun.clone(), Unsent::nothing(begun));
                    let words = Unsent {
                        text: text.clone(),
                        ..Unsent::nothing(MessageTo::Thread(thread))
                    };
                    Pending::Denied(words, id)
                }
                _ => Pending::Answer(thread, id),
            };
            self.request(req, what);
            self.read_sheet();
        }
    }

    /// The computer did not take an answer: the chat of the request is loaded again, with the request if
    /// that still waits.
    fn not_answered(&mut self, thread: ThreadId, id: &ApprovalId) {
        self.state.answering.remove(id);
        if self.state.logs.contains_key(&thread) {
            self.ask_chat(thread);
        }
    }

    /// Give the server every text it does not have yet.
    fn save(&mut self) {
        self.saving = false;
        self.keep_here();
        self.save_pads();
        self.keep_pads(false);
        if self.state.conn == Link::Online {
            for req in self.state.unsaved() {
                self.request(req, Pending::Other);
            }
        }
    }

    /// Send what waits for its files, if they are there; let go of files that are sent.
    fn settle(&mut self) {
        let waits: Vec<_> = self.state.waits.keys().cloned().collect();
        for to in waits {
            match self.state.still_waits(&to).map(|w| w.cut) {
                Some(cut) if self.state.conn == Link::Online => self.send(&to, cut),
                Some(_) => {}
                None => _ = self.state.waits.remove(&to),
            }
        }
        let held = self.pending.values().flat_map(|p| match p {
            Pending::Sent(u) | Pending::Unqueued(u) => &u.files[..],
            Pending::Starting(s) => &s.u.files[..],
            _ => &[],
        });
        let held: Vec<_> = held.cloned().collect();
        self.state.tidy(&held);
    }

    /// Write down what the computer cannot have now (`bunshn_client::here`), and what others are
    /// still to have.
    fn keep_here(&mut self) {
        let Some(store) = &self.store else {
            return;
        };
        let (last, version) = &mut self.here;
        let mut texts = last.texts.clone();
        texts.retain(|t| t.env != self.computer && self.computers.get(&t.env).is_some());
        let mut boxes: Vec<_> = self.state.unsent.keys().collect();
        boxes.sort_by_cached_key(|to| key(to));
        for to in boxes {
            // What is on the disk stays there until the computer says that it has it.
            let mut listed = last.texts.iter();
            let listed = listed.any(|t| t.env == self.computer && t.now.to == *to);
            let away = listed || self.state.conn != Link::Online;
            if let Some((now, had)) = self.state.saved.keep(self.state.typed(to), away) {
                let env = self.computer.clone();
                texts.push(Text { env, now, had });
            }
        }
        let here = Here {
            texts,
            files: Vec::new(),
        };
        if here != *last || store.failed() {
            *version += 1;
            store.write(*version, &here, &[]);
            *last = here;
        }
    }

    /// Delete what was typed here for a computer.
    fn drop_here(&mut self, computer: &str) {
        let (here, version) = &mut self.here;
        let had = here.texts.len();
        here.texts.retain(|t| t.env != computer);
        if let Some(store) = &self.store
            && here.texts.len() != had
        {
            *version += 1;
            store.write(*version, here, &[]);
        }
    }

    /// Take over the texts that a test build kept in files of its own (`attach::old_texts`). Says
    /// what is to be told to the user.
    fn take_old_texts(&mut self, dir: &Path) -> Option<String> {
        // Without a store they wait for the next start.
        let store = self.store.as_ref()?;
        let (here, version) = &mut self.here;
        let (mut read, mut lost) = (Vec::new(), false);
        for computer in &self.computers.list {
            let env = id_of(&computer.pairing);
            let files = attach::store(dir, &env);
            let Some((texts, whole)) = attach::old_texts(&files) else {
                continue;
            };
            read.push(files);
            lost |= !whole;
            for old in texts.into_iter().filter(|u| !u.is_empty()) {
                let mut its = here.texts.iter_mut();
                match its.find(|t| t.env == env && t.now.to == old.to) {
                    // Both are only here: neither may be lost, and none is there twice.
                    Some(t) => {
                        if old.text.contains(&t.now.text) {
                            t.now.text = old.text;
                        } else if !t.now.text.contains(&old.text) {
                            t.now.text = both(&old.text, &t.now.text);
                        }
                        t.now.files = all(&old.files, &t.now.files);
                    }
                    // What the computer had was not kept: the connect puts the two together.
                    None => here.texts.push(Text {
                        env: env.clone(),
                        had: Unsent::nothing(old.to.clone()),
                        now: old,
                    }),
                }
            }
        }
        if read.is_empty() {
            return None;
        }
        *version += 1;
        store.write(*version, here, &[]);
        // Else they are read again at the next start.
        if !store.failed() {
            read.iter().for_each(|files| attach::drop_old_texts(files));
        }
        let why = "Some of what you had typed without a connection could not be read and is lost.";
        lost.then(|| why.to_owned())
    }

    /// Take up what `computer` was not given before, for its next connect to settle.
    fn take_here(&mut self) {
        let texts = self.here.0.texts.iter();
        for t in texts.filter(|t| t.env == self.computer) {
            self.state.saved.restore(t.had.clone());
            self.state.unsent.insert(t.now.to.clone(), t.now.clone());
        }
    }

    /// The first message of a new thread, while it is on its way.
    fn starting(&self, to: &MessageTo) -> Option<&Unsent> {
        self.pending.values().find_map(|p| match p {
            Pending::Sent(u) if u.to == *to && !matches!(to, MessageTo::Thread(_)) => Some(u),
            Pending::Starting(s) if s.u.to == *to => Some(&s.u),
            _ => None,
        })
    }

    /// Send what is typed for a thread; the first message of a new one makes it, and while an
    /// agent works the message waits for the end of its turn. If that fails or the reply is lost,
    /// the text goes back into its box. It waits for its files, without those shared after `cut`.
    fn send(&mut self, to: &MessageTo, cut: u64) {
        let text = self.state.typed(to).text;
        // It stays in the box, and the line above says why.
        if self.state.conn == Link::Online
            && let Some(p) = self.state.signed_out(to)
            && !waiting::own_command(&text)
        {
            return self.ask_account(p);
        }
        if self.queues(&text) {
            return self.queue_box(to, cut);
        }
        // While a new thread starts, its next message waits in the box.
        if self.state.conn != Link::Online {
            if waiting::own_command(&text) {
                let name = text.split_whitespace().next().unwrap_or_default();
                self.error = format!("{name} needs a connection.");
            }
            return;
        }
        if self.starting(to).is_some() || self.first_waits(to) {
            return;
        }
        self.state.waits.remove(to);
        match self.state.ready(to, cut) {
            Ok(()) => {}
            Err(None) => return self.state.wait(to, cut),
            Err(Some(why)) => {
                self.error = why;
                return;
            }
        }
        let mut u = self.state.typed(to);
        u.text = u.text.trim().to_owned();
        let left = self.state.split(&mut u, cut);
        if u.is_empty() {
            return;
        }
        // The server keeps the text until it has the message, whatever happens in between.
        self.save();
        self.state.put(Unsent {
            files: left,
            ..Unsent::nothing(to.clone())
        });
        self.post(u);
    }

    /// Send a message as it is; its box is left alone.
    fn post(&mut self, u: Unsent) {
        self.error.clear();
        self.state.saved.sending(&u.to);
        match self.start_in_steps(&u) {
            true => self.live().wrote(&u.to, &u.text),
            false => self.post_as(u, Pending::Sent),
        }
    }

    fn post_as(&mut self, u: Unsent, then: impl FnOnce(Unsent) -> Pending) {
        let req = message_request(&u, self.busy(&u.to));
        self.live().wrote(&u.to, &u.text);
        self.request(req, then(u));
    }

    fn live(&mut self) -> &mut live::Live {
        self.live.entry(self.computer.clone()).or_default()
    }

    /// A thread is on a message, or one is on its way to it.
    fn busy(&self, to: &MessageTo) -> bool {
        let sent = |p: &Pending| match p {
            Pending::Sent(u) | Pending::Quick(u, _) => u.to == *to,
            Pending::Starting(s) => s.u.to == *to,
            _ => false,
        };
        let works = |t: &Thread| t.status != ThreadStatus::Idle;
        let thread = to.thread().and_then(|id| self.state.thread(id));
        thread.is_some_and(works) || self.pending.values().any(sent)
    }

    /// The server answered a message; `None` if the connection went first.
    fn sent(&mut self, u: Unsent, reply: Option<Reply>) {
        self.state.saved.sent(&u.to);
        match reply {
            Some(Ok(Response::Thread(t))) => {
                self.live().made(&u.to, &u.text, &t.id);
                self.state.switches.remove(&u.to);
                self.aloud_made(&u.to, &t.id);
                if self.state.started(u, t) {
                    self.load(true);
                }
            }
            Some(Ok(_)) => {}
            lost => {
                if let Some(Err(e)) = lost {
                    self.error = e.message;
                    self.live().refused(&u.to, &u.text);
                }
                self.state.restore(u);
            }
        }
        // A text may have changed its box.
        self.save();
    }

    /// Put dictated words behind what is in a message box. With `send`, and no other text in the
    /// box, send them at once with the files there: not with those shared after `cut`.
    fn said(&mut self, to: &MessageTo, words: &str, send: bool, cut: u64) {
        if words.is_empty() {
            return;
        }
        let now = self.state.typed(to);
        let typed = now.text;
        let alone = remarks::untyped(&typed);
        let setup = self.state.setup_to_keep(to);
        self.state.put(Unsent {
            to: to.clone(),
            text: remarks::and_said(&typed, words),
            setup,
            files: now.files,
        });
        if send && alone {
            self.send(to, cut);
        }
        self.save();
    }

    /// Nothing asked so far will be answered.
    fn hang_up(&mut self) {
        let mut lost: Vec<_> = self.pending.drain().collect();
        // The newest first: each goes in front of what is in its box.
        lost.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
        for (_, p) in lost {
            match p {
                Pending::Sent(u) => self.sent(u, None),
                Pending::Starting(s) => self.sent(s.u, None),
                Pending::Quick(u, tx) => {
                    let end = self.quick_sent(u, None);
                    let _ = tx.try_send(end);
                }
                // Twice is better than lost.
                Pending::Unqueued(u) | Pending::Denied(u, _) => self.state.restore(u),
                Pending::Below(asked, said) => {
                    let why = "The connection was lost, so this may not have been answered.";
                    if let Some(why) = self.state.put_back(asked, said, why) {
                        self.error = why;
                    }
                }
                Pending::Upload(id, _) => self.state.restage(id, |s| s.at = At::Waiting),
                _ => {}
            }
        }
        self.state.answering.clear();
        self.unread();
    }
}

/// The app's one long-lived object.
#[derive(uniffi::Object)]
pub struct Core {
    inner: Arc<Mutex<Inner>>,
    listener: Arc<dyn Listener>,
    /// Where `computers.json` is kept.
    dir: PathBuf,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// When it goes, what was said is written down or thrown away: nothing holds it any more.
struct Release<'a>(&'a Core);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        if lock(&self.0.inner).hold.take().is_some() {
            self.0.listener.changed();
        }
    }
}

/// The time before something is tried again; the tests do not wait for it.
fn pause(secs: u64) -> Duration {
    if cfg!(test) {
        Duration::from_millis(secs)
    } else {
        Duration::from_secs(secs)
    }
}

/// Unix milliseconds.
fn now_ms() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |d| d.as_millis() as i64)
}

/// `Chat::key` and `ListItem::Unsent::key`.
fn key(to: &MessageTo) -> String {
    serde_json::to_string(to).unwrap_or_default()
}

/// A pasted or scanned pairing: the `bunshn://pair` link, or the contents of a `pairing.json`.
/// The error says what is wrong with the link.
fn parse_pairing(text: &str) -> anyhow::Result<Pairing> {
    let text = text.trim();
    bunshn_client::parse_pair_link(text).or_else(|e| serde_json::from_str(text).map_err(|_| e))
}

/// Reads the token that is saved for a computer.
fn saved_token(
    inner: &Arc<Mutex<Inner>>,
    computer: &str,
) -> impl Fn() -> Option<String> + Send + 'static {
    let (inner, computer) = (Arc::downgrade(inner), computer.to_owned());
    move || {
        let inner = inner.upgrade()?;
        let me = lock(&inner);
        me.computers
            .get(&computer)
            .map(|c| c.pairing.token.0.clone())
    }
}

/// Connect to a computer, leaving the one before.
fn connect(
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    dir: &Path,
    me: &mut Inner,
    pairing: Pairing,
) {
    me.disconnect();
    me.computer = id_of(&pairing);
    me.address = computers::host(&pairing.addr).to_owned();
    kept::open(inner, listener, dir, me);
    // After it: what was typed here is newer than what the computer had then.
    me.take_here();
    me.state.open_store(attach::store(dir, &me.computer));
    me.mirror_waiting();
    let (inner, listener, dir) = (inner.clone(), listener.clone(), dir.to_owned());
    let (conn, computer) = (me.conn, me.computer.clone());
    let sink = {
        let (inner, listener, dir) = (inner.clone(), listener.clone(), dir.clone());
        move |msg| on_net(&inner, &listener, &dir, conn, &computer, msg)
    };
    let token = saved_token(&inner, &me.computer);
    let down = me.down.clone();
    me.net = Some(Net::start(
        pairing,
        token,
        down,
        net::MOST,
        me.kept.heard,
        sink,
    ));
    watch_others(&inner, &listener, &dir, me);
}

impl Core {
    /// Give the server what is typed in a second, once for all that is typed until then.
    fn save_soon(&self, me: &mut Inner) {
        if !std::mem::replace(&mut me.saving, true) {
            let inner = self.inner.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(1));
                lock(&inner).save();
            });
        }
    }

    fn open_child(&self, child: ChildOf) {
        lock(&self.inner).open(MessageTo::Child(child));
        self.listener.changed();
    }

    /// Keep picked files for a message box, and send them to the computer.
    fn stage(&self, computer: &str, to: MessageTo, files: &[Picked], shared: bool) {
        let store = attach::store(&self.dir, computer);
        let mut wrong = Vec::new();
        for file in files {
            let room = |me: &Inner| me.computer != computer || me.state.has_room(&to);
            if !room(&lock(&self.inner)) {
                wrong.push(format!("A message takes at most {MAX_ATTACHMENTS} files."));
                break;
            }
            match attach::stage(&store, &to, file, shared) {
                Ok(staged) => {
                    let mut me = lock(&self.inner);
                    if me.computer == computer {
                        me.state.staged.push(staged);
                        // A new thread is in the list with its files alone too.
                        let nothing = Unsent::nothing(to.clone());
                        me.state.unsent.entry(to.clone()).or_insert(nothing);
                    }
                }
                Err(why) => wrong.push(why),
            }
        }
        // Kept or refused, the copies made for this are done with.
        for file in files.iter().flat_map(|f| [&f.path, &f.smaller]) {
            let _ = std::fs::remove_file(file);
        }
        let mut me = lock(&self.inner);
        me.error = wrong.join("\n");
        upload(&self.inner, &mut me);
        drop(me);
        self.listener.changed();
    }

    /// Do something with a file that was picked here.
    fn staged(&self, id: &str, act: impl FnOnce(&mut State, u64)) {
        let mut me = lock(&self.inner);
        if let Some(id) = me.state.staged_by(id).map(|s| s.id) {
            act(&mut me.state, id);
            me.error.clear();
            me.settle();
            me.save();
            upload(&self.inner, &mut me);
        }
        drop(me);
        self.listener.changed();
    }

    /// Change a thread of the list. The event that says so changes the list.
    fn change(&self, req: Request) {
        let mut me = lock(&self.inner);
        if me.state.conn == Link::Online {
            me.error.clear();
            me.request(req, Pending::Other);
        }
        drop(me);
        self.listener.changed();
    }

    /// Speech to text on the server, then the rewrite `polish` asks for (one tool-less call to
    /// the thread's harness).
    async fn transcribe(
        &self,
        provider: Option<Provider>,
        on: &str,
        pcm: Vec<u8>,
        polish: Polish,
        custom: &str,
    ) -> Result<String, CoreError> {
        let _release = Release(self);
        let samples = pcm.as_chunks::<2>().0.iter();
        let samples: Vec<i16> = samples.map(|b| i16::from_le_bytes(*b)).collect();
        let mut said = Vec::new();
        for clip in clips(&samples) {
            said.push(self.hear(on, clip).await?.trim().to_owned());
        }
        said.retain(|s| !s.is_empty());
        let text = said.join(" ");
        let Some(instruction) = polish.instruction(custom).filter(|_| !text.is_empty()) else {
            return Ok(text);
        };
        let req = Request::PolishText {
            provider: provider.unwrap_or(Provider::ClaudeCode),
            model: None,
            // The user is waiting to send.
            effort: Some(Effort::Low),
            instruction,
            text: text.clone(),
        };
        // A failed rewrite keeps the transcript as heard.
        Ok(match self.ask_of(Some(on), req).await {
            Ok(Response::Text(tidy)) if !tidy.trim().is_empty() => tidy,
            _ => text,
        })
    }

    /// The words of one clip. What was said must not be lost: whatever is wrong, it is tried
    /// again until it works or the user throws the recording away, which drops this. Only the
    /// computer `on`, which it was said for, is asked.
    async fn hear(&self, on: &str, clip: &[i16]) -> Result<String, CoreError> {
        let mut hold = None;
        loop {
            // A tenth of a second of silence finds out if it works now, without sending it all.
            let held = hold.is_some();
            let pcm = if held { vec![0; 1600] } else { clip.to_vec() };
            let why = match self.ask_of(Some(on), Request::Transcribe { pcm }).await {
                Ok(Response::Text(_)) if held => {
                    hold = None;
                    lock(&self.inner).hold = None;
                    self.listener.changed();
                    continue;
                }
                Ok(Response::Text(text)) => return Ok(text),
                Ok(_) => Hold::Failed {
                    why: "Unexpected answer".to_owned(),
                },
                Err(e) if e.code == ErrorCode::Downloading => Hold::Download,
                Err(e) => Hold::Failed { why: e.message },
            };
            let (changed, online) = {
                let mut me = lock(&self.inner);
                if me.computer != on {
                    return Err(failed(ELSEWHERE));
                }
                if me.net.is_none() {
                    return Err(failed("Not connected"));
                }
                // Without a connection, the screen says that already.
                hold = (me.state.conn == Link::Online).then_some(why);
                let changed = me.hold != hold;
                me.hold = hold.clone();
                let online = hold.is_none().then(|| {
                    let (tx, rx) = smol::channel::bounded::<()>(1);
                    me.until_online.push(tx);
                    rx
                });
                (changed, online)
            };
            if changed {
                self.listener.changed();
            }
            if let Some(online) = online {
                let _ = online.recv().await;
                continue;
            }
            let wait = if hold == Some(Hold::Download) { 5 } else { 30 };
            smol::Timer::after(pause(wait)).await;
        }
    }

    /// Send `req` and wait for its answer.
    async fn ask(&self, req: Request) -> Reply {
        self.ask_of(None, req).await
    }

    /// The same, but only if the computer is still the one `on`.
    async fn ask_of(&self, on: Option<&str>, req: Request) -> Reply {
        let lost = |why: &str| {
            Err(ProtoError {
                code: ErrorCode::Internal,
                message: why.to_owned(),
            })
        };
        let (tx, rx) = smol::channel::bounded(1);
        {
            let mut me = lock(&self.inner);
            let moved = on.is_some_and(|on| on != me.computer);
            if moved || me.net.is_none() || me.state.conn != Link::Online {
                return lost("Not connected");
            }
            me.request(req, Pending::Reply(tx));
        }
        // The sender is dropped when the connection goes.
        rx.recv().await.unwrap_or_else(|_| lost(LOST))
    }
}

/// A recording as clips the server takes, cut where it is quietest in the last ten seconds of
/// each, so that no word is cut in two.
fn clips(mut pcm: &[i16]) -> Vec<&[i16]> {
    const MOMENT: usize = 1600;
    let mut out = Vec::new();
    while pcm.len() > MAX_TRANSCRIBE_SAMPLES {
        let moments =
            (MAX_TRANSCRIBE_SAMPLES - 100 * MOMENT..MAX_TRANSCRIBE_SAMPLES).step_by(MOMENT);
        let volume = |at: &usize| -> u64 {
            let moment = &pcm[*at..*at + MOMENT];
            moment.iter().map(|s| u64::from(s.unsigned_abs())).sum()
        };
        let quietest = moments.min_by_key(volume).unwrap_or_default();
        let (clip, rest) = pcm.split_at(quietest + MOMENT / 2);
        out.push(clip);
        pcm = rest;
    }
    out.push(pcm);
    out
}

/// Apply what the network thread says, then tell the app.
fn on_net(
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    dir: &Path,
    conn: u64,
    computer: &str,
    msg: NetMsg,
) {
    let (tell, glance) = {
        let mut news = Vec::new();
        let mut guard = lock(inner);
        let me = &mut *guard;
        if conn != me.conn {
            // A connection that was left says nothing more, but tokens rotate.
            if let NetMsg::Paired(p) = msg {
                me.new_token(dir, computer, p.token.0, false);
            }
            return;
        }
        if !matches!(msg, NetMsg::Offline(_)) {
            me.live().hears();
        }
        let before = me.state.waiting();
        // A whole list may end what was asked before this app was started.
        let mut listed = matches!(msg, NetMsg::Online(Some(_), _));
        let head = me.net.as_ref().map_or(0, |net| {
            // As of `msg`: this is the thread that hears them.
            me.kept.heard = net.at.heard.load(Ordering::Relaxed);
            net.at.head.load(Ordering::Relaxed)
        });
        // Requests are answered after what was missed.
        let answered = matches!(msg, NetMsg::Response(..));
        match msg {
            NetMsg::Version(version) => me.state.version = version,
            NetMsg::Online(snapshot, unsent) => {
                me.outbox.connected(computer);
                me.kept_online(snapshot.is_some());
                me.state.conn = Link::Online;
                me.followed = None;
                me.until_online.clear();
                me.asks_wait.clear();
                me.state.ask_again();
                me.ask_helper();
                look(inner, listener, me);
                if let Some(s) = snapshot {
                    news = me.state.take(s);
                    me.kept_listed();
                    if let Some(live) = me.live.get_mut(computer) {
                        live.listed(&me.state);
                    }
                }
                for (page, mine) in me.live().unsure() {
                    me.request(page, Pending::Live(Box::new(mine)));
                }
                me.state.unsent_listed(unsent);
                // Before what is typed on them is saved: whether the last save arrived shows then.
                me.pads_back();
                me.save();
                // It may have been changed.
                me.state.offers = Offers::default();
                me.load(true);
                me.commands_back();
            }
            NetMsg::Offline(link) => {
                me.lists_skills = None;
                me.runs_scripts = None;
                me.observed.shows = None;
                (me.state.keeps_allowed, me.state.allowed) = (false, None);
                me.tracks_automations = None;
                me.state.helpers.offline();
                me.state.widgets.offline();
                me.state.commands.pause();
                me.pads_away();
                me.kept_offline(&link);
                me.state.conn = link;
                // Too old to talk to is when an update matters most.
                if me.state.conn == Link::OldComputer {
                    look(inner, listener, me);
                }
                me.outbox.disconnected(computer);
                me.stop_hearing();
                me.hang_up();
                me.keep_here();
                me.keep_pads(true);
            }
            NetMsg::Paired(pairing) => {
                me.note_new(&pairing);
                me.computers.put(pairing);
                me.computers.current = Some(computer.to_owned());
                me.trying = false;
                me.renewed = true;
                me.save_computers(dir);
            }
            NetMsg::PairFailed(link) => {
                me.pair_error = match link {
                    Link::OldApp => "Your computer has a newer Bunshn. Update this app, then scan \
                         again."
                        .to_owned(),
                    Link::OldComputer => "Your computer has an older Bunshn. Update that, then \
                         scan again."
                        .to_owned(),
                    Link::Offline { why } => format!(
                        "Your phone cannot reach your computer at {}. Both must be on the same \
                         network. ({why})",
                        me.address
                    ),
                    _ => "That code did not work. A code lasts 5 minutes and works once: show a \
                         new one and scan again."
                        .to_owned(),
                };
                // Back to the computer from before, if there is one.
                match me.computers.current().map(|c| c.pairing.clone()) {
                    Some(before) => connect(inner, listener, dir, me, before),
                    None => me.disconnect(),
                }
            }
            NetMsg::Event(e) => {
                if let Event::TurnStarted { thread_id, .. } = &e {
                    me.state.failed.remove(thread_id);
                }
                if let Event::TurnCompleted {
                    thread_id,
                    ok: false,
                    error,
                    ..
                } = &e
                    && error.as_deref() != Some("interrupted")
                {
                    me.turn_failed(thread_id, error.as_deref());
                }
                if let Event::ThreadRewound { thread_id, .. } = &e
                    && me.state.logs.contains_key(thread_id)
                {
                    me.ask_turns(thread_id.clone());
                }
                // They say how long a turn took, what it used, and if it can be undone.
                if let Event::TurnStarted { thread_id, .. } | Event::TurnCompleted { thread_id, .. } =
                    &e
                    && me.state.logs.contains_key(thread_id)
                {
                    me.ask_turns(thread_id.clone());
                }
                // It says what its turn changed. Asked for whole, as the turns before it may not be
                // known here.
                if let Event::TurnCheckpointed { thread_id, .. } = &e
                    && me.state.logs.contains_key(thread_id)
                {
                    me.ask_turns(thread_id.clone());
                }
                if let Event::ToolCallFinished {
                    thread_id, call_id, ..
                } = &e
                {
                    me.helper_changed(thread_id, call_id);
                }
                me.kept_event(&e, listener.as_ref());
                me.state.git_heard(&e);
                if let Some(live) = me.live.get_mut(computer) {
                    live.note(&e, &me.state);
                }
                let turned = matches!(e, Event::ThreadUpdated(_));
                news.extend(me.state.hear(e));
                if turned {
                    me.aloud_turned();
                }
                // What went on before the app was started is not news.
                if !me.state.listed {
                    news.clear();
                }
                // Of a sub-thread that has just been started.
                me.load(false);
            }
            NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(u)) => {
                me.state.unsent_changed(u, false);
                me.keep_here();
            }
            NetMsg::Ephemeral(EphemeralEvent::TakesMessages { days }) => {
                me.outbox.takes_for(computer, days);
            }
            NetMsg::Ephemeral(EphemeralEvent::ListsSkills) => me.lists_skills = Some(conn),
            NetMsg::Ephemeral(EphemeralEvent::AllowedChanged) => {
                me.state.keeps_allowed = true;
                me.state.allowed_news += 1;
            }
            NetMsg::Ephemeral(EphemeralEvent::FailedTurns(all)) => me.failed_turns(all),
            NetMsg::Ephemeral(EphemeralEvent::RunsScripts) => me.runs_scripts = Some(conn),
            NetMsg::Ephemeral(EphemeralEvent::ShowsFigures) => me.observed.shows = Some(conn),
            NetMsg::Ephemeral(EphemeralEvent::TracksAutomations) => {
                me.tracks_automations = Some(conn)
            }
            NetMsg::Ephemeral(EphemeralEvent::ShowsHelpers) => {
                me.state.helpers.shows = Some(conn);
                me.ask_helper();
            }
            NetMsg::Ephemeral(EphemeralEvent::HelperChanged { thread_id, helper }) => {
                let call = helper.call_id.clone();
                me.state.helpers.known.hear(&thread_id, helper);
                me.helper_changed(&thread_id, &call);
            }
            NetMsg::Ephemeral(e @ EphemeralEvent::RunDefaults(_)) => {
                me.state.offers.runs.hear(&e);
                me.learn_model();
            }
            NetMsg::Ephemeral(e) => {
                let news = me.command_event(&e).or_else(|| me.pad_event(&e));
                let news = news.or_else(|| me.place_shown(&e));
                let news = news.or_else(|| me.widget_event(&e));
                if !news.unwrap_or_else(|| me.state.apply_ephemeral(e)) {
                    return;
                }
            }
            NetMsg::Progress(id, sent) => {
                if let Some(Pending::Upload(id, _)) = me.pending.get(&id) {
                    let going = |s: &&mut attach::Staged| s.id == *id;
                    if let Some(s) = me.state.staged.iter_mut().find(going) {
                        s.at = At::Going(sent.min(s.goes().1));
                    }
                }
                drop(guard);
                return listener.changed();
            }
            NetMsg::Response(id, result) => {
                // It has said by now whether it takes messages.
                me.outbox.heard(computer);
                match (me.pending.remove(&id).unwrap_or(Pending::Other), result) {
                    (Pending::Helpers(thread), Ok(Response::Helpers(all))) => {
                        me.state.helpers.known.put(&thread, all);
                    }
                    // Asked again on the next connection, or as the chat is opened.
                    (Pending::Helpers(_), _) => {}
                    (Pending::Helper(thread, call), reply) => me.came_helper(thread, call, reply),
                    (Pending::Widgets, reply) => me.came_widgets(reply),
                    (Pending::SetWidget(id), reply) => me.widget_set(&id, reply),
                    (Pending::Message(id), reply) => me.message_answered(&id, reply),
                    (Pending::WaitingUpload(id, file), Ok(Response::Uploaded(at))) => {
                        me.outbox.uploaded(&id, &file, at, now_ms());
                        let _ = me.write_waiting();
                    }
                    (Pending::WaitingUpload(id, _), reply) => {
                        let why = reply
                            .err()
                            .map_or("Unexpected answer".to_owned(), |e| e.message);
                        if let Some(w) = me.outbox.refused(&id) {
                            me.give_back(w, true, why);
                        }
                    }
                    (Pending::Reply(tx), result) => {
                        let _ = tx.try_send(result);
                    }
                    (Pending::Sent(u), result) => me.sent(u, Some(result)),
                    (Pending::Starting(s), result) => me.stepped(*s, result),
                    (Pending::Quick(u, tx), result) => {
                        let _ = tx.try_send(me.quick_sent(u, Some(result)));
                    }
                    (Pending::Unqueued(u), Ok(_)) => {
                        me.live().refused(&u.to, &u.text);
                        me.state.restore(u);
                        me.save();
                    }
                    (
                        Pending::Timeline(thread, heard),
                        Ok(Response::TimelinePage {
                            timeline,
                            more,
                            users_before,
                        }),
                    ) => {
                        if me.state.logs.contains_key(&thread) {
                            let page = kept::Page::new(&timeline, more, users_before);
                            me.keep(thread.clone(), heard, page);
                        }
                        me.state.on_log(&thread, |log, at| {
                            log.load(timeline, more, users_before, at);
                        });
                    }
                    (
                        Pending::LastReply(thread, heard),
                        Ok(Response::TimelinePage {
                            timeline,
                            more,
                            users_before,
                        }),
                    ) => {
                        // Its page may be here by now.
                        let waits = me.state.logs.get(&thread).is_some_and(|log| log.brief);
                        if waits && !Load::Reply.is_enough(&timeline) {
                            me.ask_page(thread, Load::Page);
                        } else if waits {
                            let page = kept::Page::new(&timeline, more, users_before).brief();
                            me.keep(thread.clone(), heard, page);
                            me.state.on_log(&thread, |log, at| {
                                log.load_reply(timeline, more, users_before, at);
                            });
                        }
                    }
                    (what @ (Pending::Keep(..) | Pending::KeepTurns(..)), reply) => {
                        me.kept_reply(what, reply);
                    }
                    (
                        Pending::Earlier(thread, before),
                        Ok(Response::TimelinePage {
                            timeline,
                            more,
                            users_before,
                        }),
                    ) => me.came_earlier(thread, before, timeline, more, users_before),
                    (Pending::Around(thread, at), reply) => me.came_around(thread, at, reply),
                    (Pending::Later(thread, at), reply) => me.came_later(thread, at, reply),
                    (Pending::Found(thread, text), reply) => me.came_found(thread, text, reply),
                    (Pending::Upload(id, original), Ok(Response::Uploaded(at))) => {
                        me.state.uploaded(id, original, at);
                        me.save();
                    }
                    (Pending::Upload(id, _), reply) => {
                        let why = reply
                            .err()
                            .map_or("Unexpected answer".to_owned(), |e| e.message);
                        me.state.restage(id, |s| {
                            me.error =
                                format!("“{}” did not get to your computer: {why}", s.goes().0);
                            s.at = At::Failed(why);
                        });
                    }
                    (Pending::Offer(_, take), Ok(offer)) => take(&mut me.state.offers, offer),
                    (Pending::Offer(req, _), Err(_)) => me.state.offers.failed.push(req),
                    (Pending::Runs(thread), reply) => me.state.commands.listed(&thread, reply),
                    (Pending::Output(thread, run), reply) => {
                        me.state.commands.opened(&thread, run, reply);
                        me.follow();
                    }
                    (Pending::Pages(top, asked, why), reply) => {
                        me.have_pages(top, asked, why, reply);
                    }
                    (Pending::Page(top, id), reply) => me.page_saved(top, id, reply),
                    (Pending::Figures(thread), reply) => me.came_figures(thread, reply),
                    (Pending::Events(thread, after), reply) => me.came_events(thread, after, reply),
                    (Pending::Event, reply) => me.came_event(reply),
                    (Pending::Turns(thread), Ok(Response::Turns(turns))) => {
                        me.state.part_turns(&thread, &turns);
                        let why = me.state.why_failed.get(&thread).cloned();
                        me.state.on_log(&thread, |log, _| {
                            if let Some((turn, why)) = why {
                                log.told_failure(turn, why);
                            }
                            log.turns(&turns);
                        });
                    }
                    (Pending::Asks(id), Ok(Response::TimelinePage { timeline, .. })) => {
                        news.extend(me.state.asked(id, Some(&timeline.approvals)));
                    }
                    (Pending::Live(mine), reply) => {
                        let chat = match reply {
                            Ok(Response::TimelinePage { timeline, .. }) => Some(timeline),
                            _ => None,
                        };
                        if let Some(live) = me.live.get_mut(computer) {
                            live.checked(*mine, chat, &me.state);
                        }
                    }
                    (Pending::Read(thread), reply) => me.have_read(&thread, reply),
                    (Pending::Below(asked, said), Err(e)) => {
                        if let (thread, Some(id)) = &asked {
                            me.not_answered(thread.clone(), id);
                        }
                        if let Some(why) = me.state.put_back(asked, said, &e.message) {
                            me.error = why;
                        }
                        me.save();
                    }
                    (Pending::Asks(id), _) => news.extend(me.state.asked(id, None)),
                    (Pending::Commands(project, provider), reply) => {
                        let list = match reply {
                            Ok(Response::Commands(list)) => Some(list),
                            _ => None,
                        };
                        me.state.offers.learn_commands(project, provider, list);
                    }
                    (Pending::Answer(thread, id), Err(e)) => {
                        me.error = e.message;
                        me.not_answered(thread, &id);
                    }
                    (Pending::Denied(u, id), Err(e)) => {
                        me.error = e.message;
                        if let MessageTo::Thread(thread) = &u.to {
                            me.not_answered(thread.clone(), &id);
                        }
                        me.state.restore(u);
                        me.save();
                    }
                    (_, Err(e)) => me.error = e.message,
                    _ => {}
                }
                // What came may say where a card goes.
                me.state.place_cards();
            }
        }
        if me.kept.catching && me.online() && (me.kept.heard >= head || answered) {
            listed |= me.caught_up();
            me.load(true);
        }
        me.fetch_next();
        if me.state.conn == Link::Online {
            for id in me.state.take_unasked() {
                me.request(watch::open_asks(id.clone()), Pending::Asks(id));
            }
        }
        me.read_sheet();
        me.take_orphans();
        me.settle();
        upload(inner, me);
        waiting::push(inner, me);
        me.read();
        me.seek();
        me.see_places();
        me.list_helpers();
        me.see_widgets();
        draw_new_diagrams(me, inner, listener);
        let tell = Tell::new(me, &me.state, computer, news, &before, listed);
        me.telling(computer, &tell);
        (tell, me.new_glance(&|at| listener.offset(at)))
    };
    listener.changed();
    if glance {
        listener.glance();
    }
    tell.tell(listener, computer);
}

/// Send the next picked file, if there is one: one at a time, so that other requests get their turn.
fn upload(inner: &Arc<Mutex<Inner>>, me: &mut Inner) {
    let Some(s) = me.state.next_upload().cloned() else {
        return;
    };
    me.state.restage(s.id, |s| s.at = At::Going(0));
    let (inner, conn, file) = (inner.clone(), me.conn, s.file(&me.state.store));
    std::thread::spawn(move || {
        let bytes = std::fs::read(file);
        let mut me = lock(&inner);
        let going = |x: &attach::Staged| x.id == s.id && matches!(x.at, At::Going(_));
        if me.conn != conn || !me.state.staged.iter().any(going) {
            return;
        }
        match bytes {
            Ok(_) if me.state.conn != Link::Online => {
                me.state.restage(s.id, |s| s.at = At::Waiting);
            }
            Ok(bytes) => {
                let (to, name) = (s.to.clone(), s.goes().0);
                let req = Request::Upload { to, name, bytes };
                me.request(req, Pending::Upload(s.id, s.original));
            }
            Err(e) => {
                me.state.restage(s.id, |s| s.at = At::Failed(e.to_string()));
                me.settle();
                upload(&inner, &mut me);
            }
        }
    });
}

/// Ask the computer about its update, and again while it is at it.
fn ask_update(
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    me: &mut Inner,
    mut ask: UpdateAsk,
) {
    me.asks += 1;
    let (conn, asks) = (me.conn, me.asks);
    let (inner, listener) = (inner.clone(), listener.clone());
    std::thread::spawn(move || {
        let mut missed = 0;
        loop {
            let pairing = {
                let me = lock(&inner);
                // The token rotates: the newest each time.
                let pairing = me.computers.get(&me.computer).map(|c| c.pairing.clone());
                match pairing {
                    Some(p) if me.conn == conn && me.asks == asks => p,
                    _ => return,
                }
            };
            let answer = smol::block_on(net::ask_update(&pairing, ask));
            let next = {
                let mut me = lock(&inner);
                if me.conn != conn || me.asks != asks {
                    return;
                }
                server_update::heard(&mut me.update, answer, &mut missed)
            };
            listener.changed();
            let Some(next) = next else { return };
            std::thread::sleep(next);
            ask = UpdateAsk::Look;
        }
    });
}

/// Look again before "Update now": what it stops may have changed since the user agreed.
fn update_now(inner: &Arc<Mutex<Inner>>, listener: &Arc<dyn Listener>, me: &Inner, shown: Choice) {
    let Some(pairing) = me.computers.get(&me.computer).map(|c| c.pairing.clone()) else {
        return;
    };
    let conn = me.conn;
    let (inner, listener) = (inner.clone(), listener.clone());
    std::thread::spawn(move || {
        let fresh = smol::block_on(net::ask_update(&pairing, UpdateAsk::Look));
        {
            let mut me = lock(&inner);
            if me.conn != conn {
                return;
            }
            match server_update::agreed(&shown, &fresh, "this phone") {
                Agreed::Go => ask_update(&inner, &listener, &mut me, UpdateAsk::Now),
                Agreed::AskAgain(choice) => {
                    me.update = Some(fresh);
                    me.ask_again = Some(choice);
                }
                // Show how it stands now.
                Agreed::Moot => ask_update(&inner, &listener, &mut me, UpdateAsk::Look),
            }
        }
        listener.changed();
    });
}

fn update_button(c: Choice) -> UpdateButton {
    UpdateButton {
        label: c.label.to_owned(),
        confirm: c.confirm,
        url: match c.act {
            Act::Open(url) => Some(url),
            Act::Ask(_) => None,
        },
    }
}

/// Look, unless an update is under way and asked about already.
fn look(inner: &Arc<Mutex<Inner>>, listener: &Arc<dyn Listener>, me: &mut Inner) {
    if me.update.as_ref().and_then(server_update::again).is_none() {
        ask_update(inner, listener, me, UpdateAsk::Look);
    }
}

/// Start a render thread for each diagram in the timeline that has no image yet.
fn draw_new_diagrams(me: &mut Inner, inner: &Arc<Mutex<Inner>>, listener: &Arc<dyn Listener>) {
    let rows = me.state.shown_log().map_or(&[][..], |log| &log.rows);
    let helper = me.state.helpers.rows().unwrap_or_default();
    let new = rows.iter().chain(helper).filter_map(|row| match row {
        Row::Diagram { kind, src } if !me.state.diagrams.contains_key(src) => {
            Some((*kind, src.clone()))
        }
        _ => None,
    });
    for (kind, src) in new.collect::<Vec<_>>() {
        draw_diagram(me, inner, listener, kind, src);
    }
}

/// Draw one that is not in `State::diagrams`, on a thread of its own.
fn draw_diagram(
    me: &mut Inner,
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    kind: DiagramKind,
    src: String,
) {
    me.state.diagrams.insert(src.clone(), Diagram::Pending);
    let (inner, listener, look) = (inner.clone(), listener.clone(), me.look.clone());
    std::thread::spawn(move || {
        let image = match diagram::render(kind, &src, &look) {
            Ok(png) => Diagram::Ready(png),
            Err(e) => Diagram::Failed(e),
        };
        // Only if its chat is still open, and the theme is the same.
        let mut me = lock(&inner);
        if me.look == look
            && let Some(slot) = me.state.diagrams.get_mut(&src)
        {
            *slot = image;
        }
        drop(me);
        listener.changed();
    });
}

#[uniffi::export]
impl Core {
    /// `data_dir`: the app's private files folder. Connects at once if the phone is paired.
    #[uniffi::constructor]
    pub fn new(data_dir: String, listener: Arc<dyn Listener>) -> Arc<Self> {
        let core = Arc::new(Core {
            inner: Default::default(),
            listener,
            dir: data_dir.into(),
        });
        {
            let mut me = lock(&core.inner);
            me.computers = Computers::load(&core.dir);
            let Opened { store, here, note } = Store::open(&core.dir);
            (me.store, me.here.0) = (store, here);
            let old = me.take_old_texts(&core.dir);
            let waited = me.open_waiting();
            if let Some(p) = me.computers.current().map(|c| c.pairing.clone()) {
                connect(&core.inner, &core.listener, &core.dir, &mut me, p);
            }
            let notes: Vec<_> = note.into_iter().chain(old).chain(waited).collect();
            me.error = notes.join("\n");
        }
        core
    }

    pub fn link(&self) -> Link {
        let me = lock(&self.inner);
        match &me.net {
            None => Link::Unpaired,
            Some(_) => me.state.conn.clone(),
        }
    }

    /// What to say about updating the computer, if anything.
    pub fn update_note(&self) -> Option<UpdateNote> {
        let me = lock(&self.inner);
        let known = me.update.as_ref()?;
        // It matters only when the two cannot talk.
        if *known == Known::TooOld && me.state.conn != Link::OldComputer {
            return None;
        }
        if matches!(known, Known::Failed(_)) {
            return None;
        }
        let view = server_update::view(known, "this phone")?;
        Some(UpdateNote {
            text: view.text,
            buttons: view.choices.into_iter().map(update_button).collect(),
            ask_again: me.ask_again.clone().map(update_button),
        })
    }

    /// The dialog for `UpdateNote::ask_again` is up.
    pub fn update_asked_again(&self) {
        lock(&self.inner).ask_again = None;
    }

    /// The button `label` of `update_note` was used; `agreed` is the `confirm` the user said yes
    /// to.
    pub fn update_computer(&self, label: String, agreed: Option<String>) {
        let mut me = lock(&self.inner);
        let view = me
            .update
            .as_ref()
            .and_then(|k| server_update::view(k, "this phone"));
        let choice = view.and_then(|v| v.choices.into_iter().find(|c| c.label == label));
        let Some(Choice {
            label,
            act: Act::Ask(ask),
            ..
        }) = choice
        else {
            return;
        };
        if ask == UpdateAsk::Now {
            let shown = Choice {
                label,
                act: Act::Ask(ask),
                confirm: agreed,
            };
            update_now(&self.inner, &self.listener, &me, shown);
        } else {
            ask_update(&self.inner, &self.listener, &mut me, ask);
        }
    }

    /// Why the last pairing did not work, "" if it did.
    pub fn pair_error(&self) -> String {
        lock(&self.inner).pair_error.clone()
    }

    /// Use a pasted or scanned pairing. False when `text` is not one.
    pub fn pair(&self, text: String) -> bool {
        let p = match parse_pairing(&text) {
            Ok(p) => p,
            Err(e) => {
                lock(&self.inner).pair_error = format!("{e:#}.");
                self.listener.changed();
                return false;
            }
        };
        // A pairing code is not worth keeping: the computer is added when its token arrives
        // (`NetMsg::Paired`).
        let code = p.token.0.starts_with(PAIR_CODE_PREFIX);
        {
            let mut me = lock(&self.inner);
            me.save();
            me.keep_pads(true);
            me.write_list();
            me.pair_error.clear();
            if !code {
                me.computers.current = Some(id_of(&p));
                me.note_new(&p);
                me.computers.put(p.clone());
                me.save_computers(&self.dir);
            }
            connect(&self.inner, &self.listener, &self.dir, &mut me, p);
            me.trying = code;
        }
        self.listener.changed();
        true
    }

    /// A pairing code is on its way to become a pairing.
    pub fn trying(&self) -> bool {
        lock(&self.inner).trying
    }

    /// The last pairing error has been seen.
    pub fn clear_pair_error(&self) {
        lock(&self.inner).pair_error.clear();
        self.listener.changed();
    }

    /// The user looks at the app again: connect now, if that has to wait.
    pub fn wake(&self) {
        let mut me = lock(&self.inner);
        me.kept_sweep();
        if let Some(net) = &me.net {
            net.wake();
        }
        me.watches.values().for_each(Watch::wake);
    }

    /// Whether the app is on the screen at all. While it is not, the computer sends no text and no
    /// output; a chat that was at work then is read again on the way back.
    pub fn shown(&self, on: bool) {
        let mut me = lock(&self.inner);
        if me.hidden != on {
            return;
        }
        me.hidden = !on;
        if on {
            me.follow();
            me.commands_back();
            me.load(true);
            me.helpers_back();
            me.widgets_seen(true);
        } else {
            let State { threads, logs, .. } = &mut me.state;
            for t in threads.iter().filter(|t| t.status != ThreadStatus::Idle) {
                if let Some(log) = logs.get_mut(&t.id) {
                    log.current = false;
                }
            }
            me.state.commands.pause();
            me.widgets_seen(false);
            me.follow();
        }
    }

    /// Whether the open chat is on the screen: not while the app shows its settings, say, or is
    /// behind another one.
    pub fn reading(&self, on: bool) {
        let mut me = lock(&self.inner);
        me.looking = on;
        // Back at the phone, perhaps after signing in.
        let open = me.state.open.clone().filter(|_| on);
        if let Some(p) = open.and_then(|to| me.state.signed_out(&to)) {
            me.ask_account(p);
        }
        me.work_open.leave();
        me.read();
        me.ask_helper();
        me.list_helpers();
    }

    /// The phone has a network (`up`), or has lost the last one.
    pub fn network(&self, up: bool) {
        let me = lock(&self.inner);
        me.down.store(!up, Ordering::Relaxed);
        // Also when it is lost: the link is checked at once, not when its idle time is over. One that
        // does not know this phone will not on another network either.
        if let Some(net) = &me.net
            && me.state.conn != Link::Unknown
        {
            net.wake();
        }
        let others = me.watches.values();
        let known = others.filter(|w| w.state.conn != Link::Unknown);
        known.for_each(Watch::wake);
    }

    /// The computers the phone is paired with.
    pub fn computers(&self) -> Vec<ComputerInfo> {
        let me = lock(&self.inner);
        let current = me.computers.current().map(|c| id_of(&c.pairing));
        let info = |c: &computers::Computer| {
            let state = me.watches.get(&id_of(&c.pairing)).map(|w| &w.state);
            let state = state.unwrap_or(&me.state);
            ComputerInfo {
                id: id_of(&c.pairing),
                name: c.name.clone(),
                address: computers::host(&c.pairing.addr).to_owned(),
                current: current == Some(id_of(&c.pairing)),
                link: state.conn.clone(),
                // The one in use has no watch: what another one without has is not known.
                version: if me.watches.contains_key(&id_of(&c.pairing))
                    || current == Some(id_of(&c.pairing))
                {
                    state.version.clone()
                } else {
                    String::new()
                },
            }
        };
        me.computers.list.iter().map(info).collect()
    }

    /// Leave the computer for another one. What is typed is given to the one left.
    pub fn switch_to(&self, id: String) {
        {
            let mut me = lock(&self.inner);
            if me.computer == id {
                return;
            }
            let Some(p) = me.computers.get(&id).map(|c| c.pairing.clone()) else {
                return;
            };
            me.save();
            me.keep_pads(true);
            me.write_list();
            me.pair_error.clear();
            me.computers.current = Some(id);
            connect(&self.inner, &self.listener, &self.dir, &mut me, p);
            me.save_computers(&self.dir);
        }
        self.listener.changed();
    }

    /// The computer just paired for the first time, which the user is asked to name: two on one
    /// address would else be called the same.
    pub fn unnamed(&self) -> Option<ComputerInfo> {
        let id = lock(&self.inner).unnamed.clone()?;
        self.computers().into_iter().find(|c| c.id == id)
    }

    /// It keeps the name it has.
    pub fn keep_name(&self) {
        lock(&self.inner).unnamed = None;
        self.listener.changed();
    }

    /// An empty name is the computer's address again.
    pub fn rename_computer(&self, id: String, name: String) {
        {
            let mut me = lock(&self.inner);
            me.unnamed.take_if(|new| *new == id);
            me.computers.rename(&id, &name);
            me.save_computers(&self.dir);
        }
        self.listener.changed();
    }

    /// Forget a computer. If it was in use, the next one is, if there is one.
    pub fn forget(&self, id: String) {
        {
            let mut me = lock(&self.inner);
            if me.computers.get(&id).is_none() {
                return;
            }
            me.computers.remove(&id);
            kept::delete(&mut me, &self.dir, &id);
            me.watches.remove(&id);
            me.told.remove(&id);
            me.live.remove(&id);
            me.outbox.take_out(|w| w.env == id);
            let _ = me.write_waiting();
            me.pair_error.clear();
            me.save_computers(&self.dir);
            if me.computer == id {
                match me.computers.current().map(|c| c.pairing.clone()) {
                    Some(next) => connect(&self.inner, &self.listener, &self.dir, &mut me, next),
                    None => me.disconnect(),
                }
            }
            me.keep_here();
            me.new_glance(&|at| self.listener.offset(at));
        }
        self.listener.changed();
        self.listener.glance();
        // Nothing that it asks can be answered from here any more.
        self.listener.waiting(id);
    }

    /// The thread list; the settled and the archived ones only if `settled` and `archived`.
    pub fn threads(&self, by_project: bool, settled: bool, archived: bool) -> Vec<ListItem> {
        let now = now_ms();
        let me = lock(&self.inner);
        let rows = me.state.list(by_project, settled, archived);
        let nav = Nav::new(&me.state.threads, &me.state.projects);
        let rows = rows.into_iter().map(|row| match row {
            ListRow::Project(p) => ListItem::Project {
                id: p.id.0.clone(),
                name: p.name.clone(),
                asking: nav.asking_in(&p.id),
            },
            ListRow::Settled => ListItem::Settled,
            ListRow::Archived => ListItem::Archived,
            ListRow::Unsent(u) => ListItem::Unsent {
                key: key(&u.to),
                text: match u.text.trim().lines().next() {
                    Some(line) => line.to_owned(),
                    None => {
                        let files = me.state.attached(&u.to);
                        let names: Vec<_> = files.into_iter().map(|f| f.name).collect();
                        names.join(", ")
                    }
                },
            },
            ListRow::Thread(t, stand) => ListItem::Thread {
                id: t.id.0.clone(),
                title: t.title.clone(),
                // What asks below it has its own mark.
                status: match (t.status, stand.status) {
                    (ThreadStatus::Idle, ThreadStatus::Working) => stand.status,
                    _ => t.status,
                }
                .into(),
                age: bunshn_client::reports::age(t.updated_at, now),
                pinned: list::pin(t).is_some(),
                // The archived ones are all done.
                settled: t.settled_at.is_some() && !t.archived,
                archived: t.archived,
                asking: nav.waiting(&t.id).len() as u32,
                unread: t.unread_at.is_some(),
                failed: nav.marked(&t.id).iter().any(|t| {
                    me.state.failed.contains(&t.id) && !me.state.limits.contains_key(&t.id)
                }),
            },
        });
        rows.collect()
    }

    /// What can be done to a thread of the list; nothing if it is gone.
    pub fn menu(&self, thread_id: String) -> Option<Menu> {
        lock(&self.inner).state.menu(&ThreadId(thread_id))
    }

    pub fn pin(&self, thread_id: String, pinned: bool) {
        let thread_id = ThreadId(thread_id);
        self.change(Request::PinThread { thread_id, pinned });
    }

    /// How many work among a thread and what is settled with it: settling stops them, so the
    /// app asks first.
    pub fn still_working(&self, thread_id: String) -> u32 {
        let me = lock(&self.inner);
        me.state.working_with(&ThreadId(thread_id)).len() as u32
    }

    pub fn settle(&self, thread_id: String, settled: bool) {
        let thread_id = ThreadId(thread_id);
        let stops = match settled {
            true => lock(&self.inner).state.working_with(&thread_id),
            false => Vec::new(),
        };
        self.note_gone(&thread_id, settled);
        // Settling first: the server then knows that what ends now is put away.
        self.change(Request::SettleThread { thread_id, settled });
        for thread_id in stops {
            self.change(Request::Interrupt { thread_id });
        }
    }

    /// Take a thread, and all under it, out of the list or back into it.
    pub fn archive(&self, thread_id: String, archived: bool) {
        let thread_id = ThreadId(thread_id);
        self.change(Request::ArchiveThread {
            thread_id,
            archived,
        });
    }

    pub fn rename(&self, thread_id: String, title: String) {
        let thread_id = ThreadId(thread_id);
        self.change(Request::RenameThread { thread_id, title });
    }

    /// For good, with all that `Menu::delete` says.
    pub fn delete(&self, thread_id: String) {
        let thread_id = ThreadId(thread_id);
        self.change(Request::DeleteThread { thread_id });
    }

    /// Why the last change to a thread of the list did not work, "" if it did.
    pub fn error(&self) -> String {
        lock(&self.inner).error.clone()
    }

    /// Show a thread: `chat` is its timeline from now on.
    pub fn open(&self, thread_id: String) {
        let mut me = lock(&self.inner);
        me.open(MessageTo::Thread(ThreadId(thread_id)));
        // Of a sub-thread that was loaded before: nothing else comes to start them.
        draw_new_diagrams(&mut me, &self.inner, &self.listener);
        drop(me);
        self.listener.changed();
    }

    /// Write a new thread in a project, or in the one last worked in, as it was left if it is
    /// written already. Its first message makes it.
    pub fn new_thread(&self, project_id: Option<String>) {
        let mut me = lock(&self.inner);
        let Some(p) = me.state.project_for_new(project_id.as_deref()) else {
            return;
        };
        let to = MessageTo::New(p.id.clone());
        me.open(to);
        drop(me);
        self.listener.changed();
    }

    /// There is a project to start a thread in.
    pub fn can_start(&self) -> bool {
        lock(&self.inner).state.project_for_new(None).is_some()
    }

    /// The thread that `new_thread` made last is still on its way to the computer: until it is
    /// there, what is said for another one would become its next message.
    pub fn still_starting(&self) -> bool {
        let me = lock(&self.inner);
        me.state.project_for_new(None).is_some_and(|p| {
            let to = MessageTo::New(p.id.clone());
            me.starting(&to).is_some() || me.first_waits(&to)
        })
    }

    /// Go on with a new thread that is written but not sent (`ListItem::Unsent`).
    pub fn open_unsent(&self, key: String) {
        if let Ok(to) = serde_json::from_str(&key) {
            lock(&self.inner).open(to);
            self.listener.changed();
        }
    }

    /// What there is to choose for a part of the open chat's thread: any of `Chat::setup`, or the
    /// agent and permissions of `Chat::runs`. `search`: only what has all these words.
    pub fn picks(&self, part: Part, search: String) -> Vec<Pick> {
        lock(&self.inner).state.picks(part, &search)
    }

    /// The Effort row and the switch of the extra mode, as for `picks`.
    pub fn thinks(&self) -> setup::Thinks {
        lock(&self.inner).state.thinks()
    }

    /// The empty chat came into sight: ask anew about what may have changed on the computer.
    pub fn first_start_again(&self) {
        lock(&self.inner).first_start_again();
    }

    /// Which agents are ready, for the empty chat before there is any thread; "" else. It asks
    /// the computer for what it does not know yet.
    pub fn first_start(&self) -> String {
        lock(&self.inner).first_start()
    }

    /// The `picks` of a part are about to be shown: get what the computer knows about them.
    pub fn ask_picks(&self, part: Part) {
        let mut me = lock(&self.inner);
        me.state.looked_at = None;
        let offers = &mut me.state.offers;
        let failed = std::mem::take(&mut offers.failed);
        offers.forget(&failed);
        me.learn_picks(part);
        drop(me);
        self.listener.changed();
    }

    /// Choose one of the `picks`. For a thread that is still to be made it is kept with the text,
    /// so the computer has it too. For one that is made, a harness only lists its models: it takes
    /// over with the model that is picked then.
    pub fn pick(&self, part: Part, id: String) {
        let mut me = lock(&self.inner);
        let req = me.state.change(part, &id);
        me.state.pick(part, &id);
        if part == Part::Harness {
            me.learn_picks(part);
        }
        me.save();
        drop(me);
        match req {
            Some(req) => self.change(req),
            None => self.listener.changed(),
        }
    }

    /// Back to the chat this one was opened from, else to the thread list.
    pub fn leave(&self) {
        let mut me = lock(&self.inner);
        if me.leave_helper() {
            return;
        }
        me.state.back();
        me.work_open.leave();
        me.error.clear();
        me.load(false);
        draw_new_diagrams(&mut me, &self.inner, &self.listener);
        me.save();
    }

    /// The open chat's message box has this text now.
    pub fn typed(&self, text: String) {
        let mut me = lock(&self.inner);
        let Some(to) = me.state.open.clone() else {
            return;
        };
        let text = remarks::retyped(&me.state.typed(&to).text, &text);
        me.state.type_text(to, text);
        self.save_soon(&mut me);
    }

    /// The card of what an agent asks has this now, not submitted: for each question the options
    /// picked and what is typed, or for a permission (`Ask::instead`) no picks and one text. Kept as
    /// unsent text is.
    pub fn fill(&self, id: String, picked: Vec<Vec<String>>, typed: Vec<String>) {
        let mut me = lock(&self.inner);
        let Some(a) = me.state.asked_here(&id) else {
            return;
        };
        let to = MessageTo::Answer(a.thread_id.clone(), a.approval_id.clone());
        let half = picked.into_iter().zip(typed);
        let half: Vec<_> = half
            .map(|(picks, typed)| HalfAnswer { picks, typed })
            .collect();
        me.state.unsent.insert(to.clone(), unsent_answer(to, &half));
        // Its card in the chat has to read that too.
        let sheet = me
            .state
            .reading
            .as_ref()
            .and_then(|open| open.read.id.as_ref());
        if sheet.is_some_and(|its| its.0 == id) {
            me.state.filled += 1;
        }
        self.save_soon(&mut me);
    }

    /// What is in the open chat's message box.
    pub fn text(&self) -> String {
        let me = lock(&self.inner);
        let to = me.state.open.as_ref();
        to.map_or(String::new(), |to| {
            remarks::apart(&me.state.typed(to).text).0
        })
    }

    /// Attach files to the message box of the chat `key` on `computer`, which may be another one
    /// than is open by now.
    pub fn attach(&self, computer: String, key: String, files: Vec<Picked>) {
        if let Ok(to) = serde_json::from_str(&key) {
            self.stage(&computer, to, &files, false);
        }
    }

    /// Put what another app shared into a message box, as `attach` does, for the user to send.
    /// Nothing here sends, nor makes what was about to go take it along.
    pub fn share(&self, computer: String, key: String, files: Vec<Picked>, text: String) {
        let Ok(to) = serde_json::from_str::<MessageTo>(&key) else {
            return;
        };
        let mut me = lock(&self.inner);
        if !text.trim().is_empty() && me.computer == computer {
            // Behind what is typed, and that does not go by itself any more.
            me.state.waits.remove(&to);
            let now = me.state.typed(&to);
            let setup = me.state.setup_to_keep(&to);
            me.state.put(Unsent {
                text: both(&now.text, text.trim()),
                setup,
                ..now
            });
            me.save();
        }
        drop(me);
        self.stage(&computer, to, &files, true);
    }

    /// Send a photo that was picked here in its own size, or smaller.
    pub fn pick_size(&self, id: String, original: bool) {
        self.staged(&id, |state, id| state.pick_size(id, original));
    }

    /// Try once more to get a file to the computer.
    pub fn attach_again(&self, id: String) {
        self.staged(&id, |state, id| {
            state.restage(id, |s| {
                if matches!(s.at, At::Failed(_)) {
                    s.at = At::Waiting;
                }
            });
        });
    }

    /// Keep the message that waits for its files in the box.
    pub fn hold_back(&self) {
        let mut me = lock(&self.inner);
        if let Some(to) = me.state.open.clone() {
            me.state.waits.remove(&to);
        }
        drop(me);
        self.listener.changed();
    }

    /// Take a file (`Chat::files`) out of the open chat's message box.
    pub fn detach(&self, id: String) {
        self.staged(&id, |state, id| state.unstage(id));
        let mut me = lock(&self.inner);
        if let (Some(to), Ok(at)) = (me.state.open.clone(), serde_json::from_str(&id)) {
            me.state.detach(&to, &at);
            me.save();
        }
        drop(me);
        self.listener.changed();
    }

    /// Give the server what is typed now, not in a second: the app may be about to stop.
    pub fn save(&self) {
        let mut me = lock(&self.inner);
        me.save();
        me.keep_pads(true);
        me.write_list();
    }

    /// What agents ask that the screen has a card for.
    pub fn asking(&self) -> Vec<String> {
        let me = lock(&self.inner);
        let asks = me.state.logs.values().flat_map(|log| &log.asks);
        let read = me.state.reading.as_ref().and_then(|o| o.read.ask.as_ref());
        let all = asks.chain(read);
        all.map(|a| a.approval_id.0.clone()).collect()
    }

    /// Whether the open thread's agent has not ended its turn.
    pub fn at_work(&self) -> bool {
        let me = lock(&self.inner);
        let open = me.state.open_thread();
        open.is_some_and(|t| t.status != ThreadStatus::Idle)
    }

    /// Whether something typed would be lost if the app stopped now. Saves what it can first.
    pub fn holds_text(&self) -> bool {
        let mut me = lock(&self.inner);
        me.save();
        let on_way = |p: &Pending| {
            matches!(
                p,
                Pending::Sent(_)
                    | Pending::Starting(_)
                    | Pending::Quick(..)
                    | Pending::Answer(..)
                    | Pending::Below(..)
                    | Pending::Unqueued(_)
                    | Pending::Denied(..)
            )
        };
        let waits = !me.state.waits.is_empty();
        let unkept = me.unwritten && !me.outbox.list().is_empty();
        me.pending.values().any(on_way) || waits || unkept || me.state.only_here()
    }

    /// Get the messages before the first one shown.
    pub fn earlier(&self) {
        let mut me = lock(&self.inner);
        let asked = |p: &Pending| matches!(p, Pending::Earlier(..));
        if let (Some(MessageTo::Thread(id)), Some(before)) = (
            me.state.open.clone(),
            me.state.shown_log().and_then(|log| log.earlier),
        ) && !me.pending.values().any(asked)
        {
            let req = Request::GetTimelinePage {
                thread_id: id.clone(),
                before: Some(before),
                limit: PAGE,
            };
            me.request(req, Pending::Earlier(id, before));
        }
    }

    /// The open thread, with as much of the agent's work as `detail` says.
    pub fn chat(&self, detail: Detail) -> Option<Chat> {
        lock(&self.inner).chat(detail)
    }

    /// A step of the open thread, or of one below it, with what went in and came back.
    pub fn step(&self, id: String) -> Option<StepView> {
        let mut me = lock(&self.inner);
        me.whole_chat();
        let open = (&me.state.open_thread()?.id, me.state.shown_log()?);
        let helpers = me.state.helpers.logs();
        let find = |(of, log): (_, &log::Log)| {
            let mut steps = log.rows.iter().rev().filter_map(log::step);
            Some((of, log.kept, steps.find(|s| s.call_id == id)?.clone()))
        };
        let mut shown = helpers.chain([open]);
        let found = shown.find_map(find);
        let (of, kept, step) = found.or_else(|| me.state.logs.iter().find_map(find))?;
        let at = me.state.place(of);
        Some(StepView {
            away: kept && step.ok.is_some(),
            ..StepView::new(&step, &at)
        })
    }

    /// The app's theme, as for `brand_palette`: diagrams are drawn in it.
    pub fn diagram_look(&self, palette: String, dark: bool) {
        let look = diagram::Look { palette, dark };
        let mut me = lock(&self.inner);
        if me.look != look {
            me.look = look;
            me.state.diagrams.clear();
            draw_new_diagrams(&mut me, &self.inner, &self.listener);
        }
    }

    /// The image of a diagram in the open thread.
    pub fn picture(&self, src: String) -> Picture {
        match lock(&self.inner).state.diagrams.get(&src) {
            Some(Diagram::Ready(png)) => Picture::Ready { png: png.clone() },
            Some(Diagram::Failed(why)) => Picture::Failed { why: why.clone() },
            _ => Picture::Pending,
        }
    }

    /// Send what is in the open chat's message box; while the agent works it waits (`Chat::queued`).
    pub fn send(&self) {
        let mut me = lock(&self.inner);
        if let Some(to) = me.state.open.clone() {
            // What is sent comes in at the end.
            me.state.leave_part();
            me.send(&to, attach::tick());
            waiting::push(&self.inner, &mut me);
        }
        drop(me);
        self.listener.changed();
    }

    /// Take a waiting message out of the open chat's queue; to `edit` it, into the message box.
    pub fn unqueue(&self, id: i64, edit: bool) {
        let mut me = lock(&self.inner);
        let its = |p: &&QueuedPrompt| p.id == id && me.state.is_open(&p.thread_id);
        let Some(p) = me.state.queued.iter().find(its).cloned() else {
            return;
        };
        if me.state.conn != Link::Online {
            return;
        }
        let thread_id = p.thread_id.clone();
        let back = if edit {
            let (text, files) = unattached(&p.text);
            Pending::Unqueued(Unsent {
                text,
                files,
                ..Unsent::nothing(MessageTo::Thread(p.thread_id))
            })
        } else {
            Pending::Other
        };
        me.request(Request::CancelQueuedPrompt { thread_id, id }, back);
    }

    /// Send the last message of the open thread again, as it was; to `edit` it first, only put it
    /// into the message box.
    pub fn retry(&self, edit: bool) {
        let mut me = lock(&self.inner);
        let said = me.state.log().and_then(|log| log.last_said());
        if let (Some(to), Some(text)) = (me.state.open.clone(), said.map(str::to_owned))
            && me.state.conn == Link::Online
            && !me.busy(&to)
        {
            let (text, files) = unattached(&text);
            let u = Unsent {
                text,
                files,
                ..Unsent::nothing(to)
            };
            if edit {
                me.state.restore(u);
                me.save();
            } else if me.queues(&u.text) {
                if let Err(back) = me.queue(u) {
                    let (u, why) = *back;
                    me.state.restore(u);
                    me.error = why;
                }
                waiting::push(&self.inner, &mut me);
            } else {
                me.post(u);
            }
        }
        drop(me);
        self.listener.changed();
    }

    /// Go on after the open thread's turn failed, in Bunshn's words: the user's message is not
    /// sent a second time.
    pub fn try_again(&self) {
        let mut me = lock(&self.inner);
        if let Some(to) = me.state.open.clone()
            && let Some(thread_id) = to.thread().cloned()
            && me.state.conn == Link::Online
            && !me.busy(&to)
            && !me.pending.contains_key(&me.tried)
            && let Some(net) = &mut me.net
        {
            let req = Request::GoOn {
                thread_id,
                provider: None,
            };
            me.tried = net.send(req);
            let sent = me.tried;
            me.pending.insert(sent, Pending::Other);
        }
        drop(me);
        self.listener.changed();
    }

    /// Undo what the turn of a message of the open thread (`Said::nth`), and all after it, did to
    /// the files, and put the message into the message box.
    pub fn edit_from(&self, nth: u32) {
        let mut me = lock(&self.inner);
        let said = me.state.log().and_then(|log| log.said(nth as usize));
        if let Some((text, Some(turn))) = said
            && me.state.conn == Link::Online
        {
            let req = Request::RewindToTurn {
                thread_id: turn.thread_id.clone(),
                turn_id: turn.turn_id.clone(),
            };
            let (text, files) = unattached(text);
            let u = Unsent {
                text,
                files,
                ..Unsent::nothing(MessageTo::Thread(turn.thread_id.clone()))
            };
            me.error.clear();
            me.request(req, Pending::Unqueued(u));
        }
        drop(me);
        self.listener.changed();
    }

    /// Write a new thread with the open one's conversation before a message (`Said::nth`), and that
    /// message to change. Its first message makes it.
    pub fn fork_from(&self, nth: u32) {
        let mut me = lock(&self.inner);
        let Some(id) = me.state.open_thread().map(|t| t.id.clone()) else {
            return;
        };
        let said = me.state.shown_log().and_then(|log| log.said(nth as usize));
        let Some((text, files)) = said.map(|(text, _)| unattached(text)) else {
            return;
        };
        let to = MessageTo::Child(ChildOf::Fork(id, Some(nth)));
        me.open(to.clone());
        // Not over an edit of it that was left unsent.
        if me.state.typed(&to).is_empty() {
            let setup = me.state.setup_to_keep(&to);
            me.state.put(Unsent {
                to,
                text,
                setup,
                files,
            });
            me.save();
        }
        drop(me);
        self.listener.changed();
    }

    /// Write a new thread that begins with all of another one's conversation.
    pub fn fork(&self, thread_id: String) {
        self.open_child(ChildOf::Fork(ThreadId(thread_id), None));
    }

    /// Write a new sub-thread: it reports back to this one.
    pub fn sub_thread(&self, thread_id: String) {
        self.open_child(ChildOf::Spawn(ThreadId(thread_id)));
    }

    /// The word at `cursor` of the open chat's message box, if it can be completed. `cursor` and
    /// the places in the answer count UTF-16 units, as Kotlin and Swift do.
    pub fn completing(&self, text: String, cursor: u32) -> Option<Completing> {
        lock(&self.inner).completing(&text, cursor)
    }

    /// A word that can be completed has been begun: get what there is.
    pub fn ask_commands(&self) {
        lock(&self.inner).learn_commands();
        self.listener.changed();
    }

    /// Interrupt the open thread's turn.
    pub fn stop(&self) {
        let mut me = lock(&self.inner);
        if let Some(MessageTo::Thread(thread_id)) = me.state.open.clone() {
            me.request(Request::Interrupt { thread_id }, Pending::Other);
        }
    }

    /// Answer a permission that an agent asks for (`chat::Ask`).
    pub fn answer(&self, id: String, answer: Answer) {
        lock(&self.inner).answer(id, Vec::new(), |approval_id, _| {
            let scope = match answer {
                Answer::InThread => Some(AllowScope::Thread),
                Answer::InProject => Some(AllowScope::Project),
                Answer::Everywhere => Some(AllowScope::Everywhere),
                _ => None,
            };
            if let Some(scope) = scope {
                return Request::AllowFor { approval_id, scope };
            }
            Request::AnswerApproval {
                approval_id,
                decision: match answer {
                    Answer::Once => ApprovalDecision::AllowOnce,
                    Answer::Always => ApprovalDecision::AllowAlways,
                    _ => ApprovalDecision::Deny,
                },
                message: None,
            }
        });
        self.listener.changed();
    }

    /// Say no to what an agent asks for, and what it should do instead.
    pub fn deny(&self, id: String, instead: String) {
        let instead = instead.trim().to_owned();
        let said = vec![HalfAnswer {
            picks: Vec::new(),
            typed: instead.clone(),
        }];
        lock(&self.inner).answer(id, said, |approval_id, _| Request::AnswerApproval {
            approval_id,
            decision: ApprovalDecision::Deny,
            message: Some(instead).filter(|m| !m.is_empty()),
        });
        self.listener.changed();
    }

    /// Allow what an agent asks for once, with a key for each of `Ask::keys`, "" for none. They go
    /// to the computer alone: nothing here keeps them.
    pub fn allow_with_keys(&self, id: String, typed: Vec<String>) {
        lock(&self.inner).answer(id, Vec::new(), |approval_id, a| Request::AllowWithKeys {
            approval_id,
            keys: chat::keys(&a, typed),
        });
        self.listener.changed();
    }

    /// Answer an agent's questions: for each, the options picked and what was typed under them.
    pub fn reply(&self, id: String, picked: Vec<Vec<String>>, typed: Vec<String>) {
        let half = picked.iter().cloned().zip(typed.iter().cloned());
        let said = half
            .map(|(picks, typed)| HalfAnswer { picks, typed })
            .collect();
        lock(&self.inner).answer(id, said, |approval_id, a| Request::AnswerQuestion {
            approval_id,
            answers: chat::answers(&a, picked, &typed),
        });
        self.listener.changed();
    }

    /// The open thread's last reply as plain text to read aloud, one `speak` call each.
    pub fn speakable(&self) -> Vec<String> {
        let me = lock(&self.inner);
        let log = me.state.log();
        log.map_or(Vec::new(), |log| model::speakable(&log.rows))
    }

    /// Write what was said into the open chat's message box, also if another chat is open by
    /// the time it is there. With `send`, and no other text in the box, it is sent at once.
    /// `pcm`: mono 16 kHz 16-bit little-endian samples.
    pub async fn dictate(
        &self,
        pcm: Vec<u8>,
        polish: Polish,
        custom: String,
        send: bool,
    ) -> Result<(), CoreError> {
        let (to, on, cut) = {
            let me = lock(&self.inner);
            (me.state.open.clone(), me.computer.clone(), attach::tick())
        };
        let to = to.ok_or_else(|| failed("No thread is open"))?;
        let provider = lock(&self.inner).state.provider(&to);
        let said = self.transcribe(provider, &on, pcm, polish, &custom).await?;
        {
            let mut me = lock(&self.inner);
            // Its thread is not in the message boxes of another computer.
            if me.computer != on {
                return Err(failed(ELSEWHERE));
            }
            me.said(&to, said.trim(), send, cut);
            waiting::push(&self.inner, &mut me);
        }
        self.listener.changed();
        Ok(())
    }

    /// The bytes of a file in the open chat's message box, or of one that was sent there
    /// (`Attached::id`); of a photo picked here, as it will go.
    pub async fn attachment(&self, id: String) -> Result<Vec<u8>, CoreError> {
        let (here, to) = {
            let me = lock(&self.inner);
            let staged = me.state.staged_by(&id).map(|s| s.file(&me.state.store));
            let here = staged.or_else(|| me.waiting_file(&id));
            (here, me.state.open.clone())
        };
        if let Some(file) = here {
            let bytes = smol::unblock(|| std::fs::read(file)).await;
            return bytes.map_err(|e| failed(e.to_string()));
        }
        let (Some(to), Ok(at)) = (to, serde_json::from_str(&id)) else {
            return Err(failed("That file is gone"));
        };
        match self.ask(Request::ReadAttached { to, at }).await? {
            Response::Image(bytes) => Ok(bytes),
            _ => Err(failed("Unexpected answer")),
        }
    }

    /// An image on the server that a reply of the open thread points to, as PNG, JPEG, GIF,
    /// WebP or BMP bytes (an SVG file arrives drawn as PNG).
    pub async fn image(&self, path: String) -> Result<Vec<u8>, CoreError> {
        let thread_id = lock(&self.inner)
            .state
            .shown_thread()
            .ok_or_else(|| failed("No thread is open"))?;
        let path = model::relative(&path, "");
        let svg = path.to_ascii_lowercase().ends_with(".svg");
        let req = Request::ReadImage { thread_id, path };
        match self.ask(req).await? {
            Response::Image(bytes) if svg => {
                // The app polls this on its UI thread.
                // A file has its own colours.
                let draw = move || {
                    let text = String::from_utf8_lossy(&bytes);
                    diagram::render(DiagramKind::Svg, &text, &Default::default())
                };
                smol::unblock(draw).await.map_err(failed)
            }
            Response::Image(bytes) => Ok(bytes),
            _ => Err(failed("Unexpected answer")),
        }
    }

    /// A text file of the open thread's workspace. `path` may carry a `:line` suffix and may
    /// be absolute if it lies inside the workspace.
    pub async fn file(&self, path: String) -> Result<FileView, CoreError> {
        let (thread_id, root) = {
            let me = lock(&self.inner);
            let id = me
                .state
                .shown_thread()
                .ok_or_else(|| failed("No thread is open"))?;
            let root = me.state.place(&id).root().to_owned();
            (id, root)
        };
        let path = model::relative(&path, &root);
        match self.ask(Request::ReadFile { thread_id, path }).await? {
            Response::File(f) => FileView::of(f),
            _ => Err(failed("Unexpected answer")),
        }
    }

    /// Whether the computer has a voice to read with.
    pub async fn voice(&self) -> Result<Voice, CoreError> {
        let voice = VOICE.to_owned();
        self.voice_after(Request::GetVoice { voice }).await
    }

    /// Have the computer download its voice. The user said yes to that.
    pub async fn download_voice(&self) -> Result<Voice, CoreError> {
        let voice = VOICE.to_owned();
        self.voice_after(Request::DownloadVoice { voice }).await
    }

    pub async fn cancel_voice(&self) -> Result<Voice, CoreError> {
        self.voice_after(Request::CancelVoiceDownload).await
    }

    /// What the computer last said of its voice.
    pub fn voice_now(&self) -> Option<Voice> {
        lock(&self.inner).state.voice.clone().map(Voice::from)
    }

    /// Text to speech on the server.
    pub async fn speak(&self, text: String) -> Result<Audio, CoreError> {
        let voice = VOICE.to_owned();
        match self.ask(Request::Speak { text, voice }).await {
            Ok(Response::Audio { rate, pcm }) => Ok(Audio {
                rate,
                pcm: pcm.into_iter().flat_map(i16::to_le_bytes).collect(),
            }),
            Ok(_) => Err(failed("Unexpected answer")),
            Err(e) => Err(e.into()),
        }
    }
}

impl Core {
    async fn voice_after(&self, req: Request) -> Result<Voice, CoreError> {
        let Response::Voice(state) = self.ask(req).await? else {
            return Err(failed("Unexpected answer"));
        };
        lock(&self.inner).state.voice = Some(state.clone());
        self.listener.changed();
        Ok(state.into())
    }
}

/// The voice of the computer, in MB.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Voice {
    /// `why`: how the last download failed, or empty.
    Missing {
        mb: u32,
        why: String,
    },
    Downloading {
        got: u32,
        mb: u32,
    },
    Ready,
}

impl From<VoiceState> for Voice {
    fn from(s: VoiceState) -> Self {
        let mb = |bytes: u64| (bytes >> 20) as u32;
        match s {
            VoiceState::Missing { bytes, why } => Self::Missing {
                mb: mb(bytes),
                why: why.unwrap_or_default(),
            },
            VoiceState::Downloading { got, bytes } => Self::Downloading {
                got: mb(got),
                mb: mb(bytes),
            },
            VoiceState::Ready => Self::Ready,
        }
    }
}

/// How loud a moment of a recording is, for the screen: 0 for silence, 1 for the loudest.
/// `pcm`: 16-bit little-endian samples.
#[uniffi::export]
pub fn loudness(pcm: Vec<u8>) -> f32 {
    let samples = pcm.as_chunks::<2>().0.iter();
    let peak = samples.map(|b| i16::from_le_bytes(*b).unsigned_abs()).max();
    let db = 20. * (f32::from(peak.unwrap_or(0).max(1)) / 32768.).log10();
    // A quiet room is at about -50 dB.
    (1. + db / 50.).clamp(0., 1.)
}

/// The address that pairing with `text` connects to, as it stands in there; none if `text` is
/// not a pairing.
#[uniffi::export]
pub fn pair_address(text: String) -> Option<String> {
    parse_pairing(&text).ok().map(|pairing| pairing.addr)
}

/// The text of a QR code in a greyscale camera frame (one byte per pixel).
#[uniffi::export]
pub fn decode_qr(luma: Vec<u8>, width: u32, height: u32) -> Option<String> {
    scan::decode(&luma, width as usize, height as usize)
}

/// A palette of the Bunshn brand (github.com/Bunshn/brand) as role to 0xRRGGBB. `palette`:
/// "sumi" or "catppuccin", anything else is Ai.
#[uniffi::export]
pub fn brand_palette(palette: String, dark: bool) -> HashMap<String, u32> {
    use bunshn_brand::{AI_DARK, AI_LIGHT, LATTE, MOCHA, SUMI_DARK, SUMI_LIGHT};
    let roles = match (&*palette, dark) {
        ("sumi", false) => SUMI_LIGHT,
        ("sumi", true) => SUMI_DARK,
        ("catppuccin", false) => LATTE,
        ("catppuccin", true) => MOCHA,
        (_, false) => AI_LIGHT,
        (_, true) => AI_DARK,
    };
    let owned = |(role, colour): (&str, u32)| (role.to_owned(), colour);
    roles.into_iter().map(owned).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::chat::{Ask, Detail, Item};
    use crate::computers::tests::{folder, pairing};
    use crate::live::Seen;
    use crate::model::tests::{msg, project, thread, tid};
    use crate::strip::{Reach, Sheet};
    use crate::work::{LineMark, Worker, WorkerKind, WorkerState};
    use bunshn_client::asks::{self, Reading};
    use bunshn_protocol::{
        DiffScope, ErrorCode, Message, ORCHESTRATOR_PROJECT, PermissionMode, PlanEntry, PlanStatus,
        ProjectId, Role, STEERED, Snapshot, ThreadOrigin, ThreadSetup, Timeline, TurnId,
    };
    use std::time::Instant;

    mod automations;
    mod git;
    mod kept;
    mod pads;
    mod reports;
    mod runs;
    mod search;
    mod selector;
    mod today;
    mod turns;
    mod waiting;

    #[test]
    fn a_bad_link_says_why_and_pairing_json_still_works() {
        let e = parse_pairing("bunshn://pair?addr=a:1&fp=ab12&token=pair-x").unwrap_err();
        assert!(e.to_string().contains("64 hex"), "{e}");
        let json = r#"{"addr":"a:1","cert_sha256":"ab","token":"t"}"#;
        assert_eq!(parse_pairing(json).unwrap().token, "t".into());
    }

    #[test]
    fn a_link_names_the_computer_it_connects_to() {
        let address = |addr: &str| {
            let fp = "ab".repeat(32);
            pair_address(format!("bunshn://pair?{addr}&fp={fp}&token=pair-x"))
        };
        assert_eq!(address("addr=a:1").as_deref(), Some("a:1"));
        assert_eq!(address("addr=%3F").as_deref(), Some("%3F"));
        for broken in ["addr=", "Addr=a:1", "addr=a:1&addr=b:1"] {
            assert_eq!(address(broken), None, "{broken}");
        }
    }

    /// A usual one.
    const PHONE: Room = Room {
        width: 411.0,
        scale: 1.0,
    };

    /// Keeps what is worth a notification.
    #[derive(Default)]
    struct Told(
        Mutex<Vec<(String, bool)>>,
        Mutex<Vec<String>>,
        Mutex<Vec<String>>,
        // The thread of each redraw: background asks redraw from their own, at any time.
        Mutex<Vec<std::thread::ThreadId>>,
        Mutex<Vec<Alert>>,
        // How often what shows outside the app has changed.
        Mutex<u32>,
        // It is on Wi-Fi.
        Mutex<bool>,
    );

    impl Listener for Told {
        fn changed(&self) {
            self.3.lock().unwrap().push(std::thread::current().id());
        }
        fn attention(&self, alert: Alert) {
            self.1.lock().unwrap().push(alert.computer.clone());
            let told = (alert.thread_id.clone(), alert.needs_you);
            self.0.lock().unwrap().push(told);
            self.4.lock().unwrap().push(alert);
        }
        fn waiting(&self, computer: String) {
            self.2.lock().unwrap().push(computer);
        }
        fn glance(&self) {
            *self.5.lock().unwrap() += 1;
        }
        fn offset(&self, _: i64) -> i32 {
            120
        }
        fn unmetered(&self) -> bool {
            *self.6.lock().unwrap()
        }
    }

    /// The app, with the test as its server.
    pub(crate) struct Phone {
        pub(crate) core: Core,
        pub(crate) requests: smol::channel::Receiver<(u64, Request)>,
        told: Arc<Told>,
    }

    impl Phone {
        /// Connected to a server with the project "p", its threads "a" and "b", and these unsent
        /// texts.
        pub(crate) fn new(unsent: Vec<Unsent>) -> Self {
            let phone = Phone::start(folder());
            let snapshot = Snapshot {
                projects: vec![project("p", "Shop")],
                threads: vec![thread("a", "p", 2), thread("b", "p", 1)],
                ..Default::default()
            };
            phone.hear(NetMsg::Online(Some(snapshot), unsent));
            phone
        }

        /// The app as it starts, with what is in `dir`: not connected yet.
        fn start(dir: PathBuf) -> Self {
            let told = Arc::new(Told::default());
            let core = Core {
                inner: Default::default(),
                listener: told.clone(),
                dir,
            };
            let (net, requests, _) = Net::queue();
            {
                let mut me = lock(&core.inner);
                me.computers.put(pairing("aa", "t"));
                me.computer = "aa".repeat(32);
                me.computers.current = Some(me.computer.clone());
                me.room = PHONE;
                crate::kept::open(&core.inner, &core.listener, &core.dir, &mut me);
                me.open_waiting();
                let store = attach::store(&core.dir, &me.computer);
                me.state.open_store(store);
                let heard = me.kept.heard;
                net.at.heard.store(heard, Ordering::Relaxed);
                net.at.head.store(heard, Ordering::Relaxed);
                me.net = Some(net);
            }
            Phone {
                core,
                requests,
                told,
            }
        }

        pub(crate) fn hear(&self, msg: NetMsg) {
            let (conn, computer) = {
                let me = lock(&self.core.inner);
                (me.conn, me.computer.clone())
            };
            self.hear_of(conn, &computer, msg);
        }

        /// Hear from the connection `conn` to `computer`.
        fn hear_of(&self, conn: u64, computer: &str, msg: NetMsg) {
            let core = &self.core;
            on_net(&core.inner, &core.listener, &core.dir, conn, computer, msg);
        }

        fn note_in(&self, link: Link, known: Known) -> Option<String> {
            let mut me = lock(&self.core.inner);
            me.state.conn = link;
            me.update = Some(known);
            drop(me);
            self.core.update_note().map(|n| n.text)
        }

        /// What it asked since the last look, and the id of the last one. How the turns of its
        /// chats ended is not worth a mention: well. Nor is what it follows.
        fn asked(&self) -> (Vec<Request>, u64) {
            let all = std::iter::from_fn(|| self.requests.try_recv().ok());
            let all = all.filter(|(_, r)| !matches!(r, Request::Follow { .. }));
            let turns = |(_, r): &(u64, Request)| matches!(r, Request::GetTurns { .. });
            let (turns, all): (Vec<_>, Vec<_>) = all.partition(turns);
            for (id, _) in turns {
                self.hear(NetMsg::Response(id, Ok(Response::Turns(vec![]))));
            }
            let (ids, requests): (Vec<u64>, _) = all.into_iter().unzip();
            (requests, ids.last().copied().unwrap_or_default())
        }

        /// The user has said this in the thread, or its agent.
        pub(crate) fn user_says(&self, thread: &str, text: &str) {
            self.hear(said(thread, text, None));
        }

        pub(crate) fn agent_says(&self, thread: &str, text: &str) {
            self.hear(NetMsg::Event(Event::MessageAppended {
                thread_id: tid(thread),
                role: Role::Assistant,
                text: text.into(),
                message_id: None,
            }));
        }

        pub(crate) fn turns_to(&self, thread: &str, status: ThreadStatus) {
            self.hear(turns(thread, status));
        }

        pub(crate) fn chat(&self) -> Chat {
            self.core.chat(Detail::ShowAll).unwrap()
        }

        pub(crate) fn items(&self) -> Vec<Item> {
            self.chat().items.into_iter().map(|i| i.item).collect()
        }
    }

    impl Drop for Phone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.core.dir);
        }
    }

    fn to(id: &str) -> MessageTo {
        MessageTo::Thread(tid(id))
    }

    fn text(to: MessageTo, text: &str) -> Unsent {
        Unsent {
            text: text.into(),
            ..Unsent::nothing(to)
        }
    }

    fn user(text: &str) -> Item {
        let (files, text) = attach::sent_files(text);
        let remarks = Vec::new();
        Item::User {
            text,
            files,
            remarks,
        }
    }

    pub(crate) fn gone() -> NetMsg {
        let why = "gone".into();
        NetMsg::Offline(Link::Offline { why })
    }

    fn said(thread: &str, text: &str, how: Option<&str>) -> NetMsg {
        NetMsg::Event(Event::MessageAppended {
            thread_id: tid(thread),
            role: Role::User,
            text: text.into(),
            message_id: how.map(str::to_owned),
        })
    }

    pub(crate) fn turns(id: &str, status: ThreadStatus) -> NetMsg {
        NetMsg::Event(Event::ThreadUpdated(Thread {
            status,
            ..thread(id, "p", 5)
        }))
    }

    fn plans(thread: &str, done: usize, of: usize) -> NetMsg {
        let status = |i| match i {
            i if i < done => PlanStatus::Completed,
            i if i == done => PlanStatus::InProgress,
            _ => PlanStatus::Pending,
        };
        let entry = |i| PlanEntry {
            content: format!("Task {}", i + 1),
            status: status(i),
        };
        NetMsg::Event(Event::PlanUpdated {
            thread_id: tid(thread),
            entries: (0..of).map(entry).collect(),
        })
    }

    fn ended(thread: &str) -> NetMsg {
        NetMsg::Event(Event::TurnCompleted {
            thread_id: tid(thread),
            turn_id: TurnId("t".into()),
            ok: true,
            error: None,
            usage: None,
        })
    }

    impl Phone {
        /// Write to a thread. The computer has it; its turn may still have to begin.
        fn writes(&self, thread: &str, words: &str) {
            let mut me = lock(&self.core.inner);
            me.post(text(to(thread), words));
        }

        /// Write to a thread, whose turn begins with that.
        fn begins(&self, thread: &str, words: &str) {
            self.writes(thread, words);
            self.hear(said(thread, words, None));
            self.hear(turns(thread, ThreadStatus::Working));
        }

        /// The leading thread, what of its plan, how many work and how many need the user.
        fn glance(&self) -> (String, u32, u32, u32, u32) {
            let g = self.core.glance();
            let lead = g.lead.map(|l| (l.thread_id, l.at, l.of));
            let (id, at, of) = lead.unwrap_or_default();
            (id, at, of, g.working, g.needs_you)
        }

        /// The computer answers what it is asked of a chat: these are its last messages.
        fn chats(&self, last: &[(&str, &str, Option<&str>)]) {
            while let Ok((id, req)) = self.requests.try_recv() {
                let Request::GetTimelinePage { thread_id, .. } = req else {
                    continue;
                };
                let its = last.iter().filter(|(t, ..)| *t == thread_id.0);
                let timeline = Timeline {
                    messages: its
                        .map(|(_, text, how)| Message {
                            id: 1,
                            thread_id: thread_id.clone(),
                            role: Role::User,
                            text: (*text).into(),
                            created_at: 7,
                            message_id: how.map(str::to_owned),
                        })
                        .collect(),
                    ..Default::default()
                };
                let page = Response::TimelinePage {
                    timeline,
                    more: false,
                    users_before: 0,
                };
                self.hear(NetMsg::Response(id, Ok(page)));
            }
        }
    }

    fn list(threads: &[(&str, ThreadStatus)]) -> NetMsg {
        let of = |(id, status): &(&str, ThreadStatus)| Thread {
            status: *status,
            ..thread(id, "p", 5)
        };
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: threads.iter().map(of).collect(),
            ..Default::default()
        };
        NetMsg::Online(Some(snapshot), vec![])
    }

    #[test]
    fn live_progress_is_of_what_this_phone_wrote_to_last() {
        use ThreadStatus::{Idle, NeedsYou, Working};
        let phone = Phone::new(vec![]);
        let nothing = (String::new(), 0, 0, 0, 0);
        // Begun on the desktop.
        phone.hear(said("a", "from there", None));
        phone.hear(turns("a", Working));
        assert_eq!(phone.glance(), nothing);
        phone.hear(ended("a"));
        phone.hear(turns("a", Idle));

        phone.begins("a", "one");
        assert_eq!(phone.glance(), ("a".into(), 0, 0, 1, 0));
        // By the computer's clock.
        assert_eq!(phone.core.glance().lead.unwrap().since, Some(5));
        let told = *phone.told.5.lock().unwrap();
        phone.hear(plans("a", 2, 5));
        assert_eq!(phone.glance(), ("a".into(), 3, 5, 1, 0));
        assert_eq!(
            phone.core.glance().lead.unwrap().text,
            "Plan 3 of 5 · Task 3"
        );
        // The same again is no news.
        phone.hear(plans("a", 2, 5));
        assert_eq!(*phone.told.5.lock().unwrap(), told + 1);

        // The one written to last leads.
        std::thread::sleep(Duration::from_millis(3));
        phone.begins("b", "two");
        assert_eq!(phone.glance(), ("b".into(), 0, 0, 2, 0));
        // One that waits for the user does not work, and says so.
        phone.hear(turns("b", NeedsYou));
        assert_eq!(phone.glance(), ("b".into(), 0, 0, 1, 1));
        let lead = phone.core.glance().lead.unwrap();
        assert_eq!(lead.text, "Needs you");
        phone.hear(turns("b", Working));
        // What joins a turn begins none, from wherever it came.
        phone.hear(said("b", "and this", Some(STEERED)));
        assert_eq!(phone.glance().3, 2);

        // The desktop or an automation began the next turn.
        phone.hear(ended("b"));
        phone.hear(said("b", "from there", None));
        phone.hear(turns("b", Working));
        assert_eq!(phone.glance(), ("a".into(), 3, 5, 1, 0));
        // All tasks done, but it still works.
        phone.hear(plans("a", 5, 5));
        assert_eq!(phone.glance(), ("a".into(), 0, 0, 1, 0));
        phone.hear(ended("a"));
        assert_eq!(phone.glance(), nothing);
    }

    #[test]
    fn live_progress_waits_for_the_turn_of_a_queued_message() {
        let phone = Phone::new(vec![]);
        phone.hear(said("a", "from there", None));
        phone.hear(turns("a", ThreadStatus::Working));
        phone.writes("a", "next");
        assert_eq!(phone.glance().3, 0);
        phone.hear(ended("a"));
        phone.hear(said("a", "next", None));
        phone.hear(turns("a", ThreadStatus::Working));
        assert_eq!(phone.glance().3, 1);
        // One steered from here is over: the same words on the desktop are not from here.
        phone.writes("a", "yes");
        phone.hear(said("a", "yes", Some(STEERED)));
        phone.hear(ended("a"));
        phone.hear(said("a", "yes", None));
        phone.hear(turns("a", ThreadStatus::Working));
        assert_eq!(phone.glance().3, 0);
        // Nor are those of one that was refused.
        phone.asked();
        phone.writes("b", "go");
        let (_, id) = phone.asked();
        let no = ProtoError {
            code: ErrorCode::BadRequest,
            message: "No".into(),
        };
        phone.hear(NetMsg::Response(id, Err(no)));
        phone.hear(said("b", "go", None));
        phone.hear(turns("b", ThreadStatus::Working));
        assert_eq!(phone.glance().3, 0);
    }

    #[test]
    fn live_progress_of_a_new_thread_but_not_of_a_side_chat() {
        let phone = Phone::new(vec![]);
        let made = |id: &str, origin| {
            NetMsg::Event(Event::ThreadCreated(Thread {
                origin,
                status: ThreadStatus::Working,
                ..thread(id, "p", 5)
            }))
        };
        let first = |words: &str| {
            let new = MessageTo::New(ProjectId("p".into()));
            lock(&phone.core.inner).post(text(new, words));
        };
        first("build it");
        phone.hear(made("new", None));
        phone.hear(said("new", "build it", None));
        assert_eq!(phone.glance(), ("new".into(), 0, 0, 1, 0));
        first("what is this");
        phone.hear(made("side", Some(ThreadOrigin::Side)));
        phone.hear(said("side", "what is this", None));
        assert_eq!(phone.glance(), ("new".into(), 0, 0, 1, 0));
    }

    #[test]
    fn live_progress_is_asked_for_after_a_gap() {
        use ThreadStatus::{Idle, Working};
        let phone = Phone::new(vec![]);
        phone.begins("a", "one");
        phone.begins("b", "two");
        // Away: the bar stops, and says since when.
        phone.hear(gone());
        let lead = phone.core.glance().lead.unwrap();
        assert!(lead.heard.is_some_and(|at| at > 0));
        // The desktop wrote to "b" meanwhile.
        phone.asked();
        phone.hear(list(&[("a", Working), ("b", Working)]));
        phone.chats(&[
            ("a", "one", None),
            ("a", "steer", Some(STEERED)),
            ("b", "from there", None),
        ]);
        assert_eq!(phone.glance(), ("a".into(), 0, 0, 1, 0));
        let lead = phone.core.glance().lead.unwrap();
        assert_eq!((lead.since, lead.heard), (Some(7), None));

        // What is repeated of earlier changes nothing until the computer has answered.
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        phone.hear(said("a", "older", None));
        phone.hear(ended("a"));
        assert_eq!(phone.glance().3, 1);
        phone.chats(&[("a", "one", None)]);
        assert_eq!(phone.glance().3, 1);

        // It ended meanwhile.
        phone.hear(gone());
        phone.hear(list(&[("a", Idle), ("b", Working)]));
        assert_eq!(phone.glance().3, 0);
    }

    #[test]
    fn live_progress_goes_on_when_another_computer_is_on_screen() {
        let phone = Phone::new(vec![]);
        phone.begins("a", "one");
        let core = &phone.core;
        let a = lock(&core.inner).computer.clone();
        // As if "a" had been left: its watch hears a whole list first.
        let mut live = lock(&core.inner).live.remove(&a).unwrap();
        let mut state = State::default();
        let working = Thread {
            status: ThreadStatus::Working,
            ..thread("a", "p", 5)
        };
        state.take(Snapshot {
            threads: vec![working],
            ..Default::default()
        });
        live.listed(&state);
        let asked = live.unsure();
        assert_eq!(asked.len(), 1);
        // The answer was lost: what was known stays.
        live.checked(asked.into_iter().next().unwrap().1, None, &state);
        lock(&core.inner).live.insert(a.clone(), live);
        assert_eq!(phone.glance().3, 1);
        // Forgotten, it shows nothing.
        core.forget(a);
        assert_eq!(phone.glance().3, 0);
    }

    #[test]
    fn the_widget_names_first_what_needs_the_user() {
        use ThreadStatus::{Idle, NeedsYou, Working};
        let phone = Phone::start(folder());
        let core = &phone.core;
        assert!(!core.glance().known);
        let of = |id: &str, status, at| Thread {
            status,
            ..thread(id, "p", at)
        };
        let below = |t: Thread| Thread {
            parent_id: Some(tid("old")),
            ..t
        };
        let side = |t| Thread {
            origin: Some(ThreadOrigin::Side),
            ..below(t)
        };
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![
                of("old", Working, 1),
                of("new", Working, 9),
                of("asks", NeedsYou, 2),
                below(of("kid asks", NeedsYou, 3)),
                // Part of the work of another, and one that only answers questions.
                below(of("kid", Working, 8)),
                side(of("side", NeedsYou, 8)),
                of("idle", Idle, 10),
            ],
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(snapshot), vec![]));
        let rows = || {
            let g = core.glance();
            let row = |r: Seen| (r.title, format!("{}{}", r.before, r.text));
            let rows: Vec<_> = g.rows.into_iter().map(row).collect();
            (g.needs_you, g.at_work, rows)
        };
        let row = |title: &str, text: &str| (title.to_owned(), text.to_owned());
        let now = |asks: &str| {
            let asks = format!("Sub-thread · {asks}");
            let first = [row("kid asks", &asks), row("asks", "Needs you")];
            (2, 2, [&first[..], &[row("new", "Working")]].concat())
        };
        assert_eq!(rows(), now("Needs you"));
        // In words that name no command.
        phone.hear(NetMsg::Event(Event::ApprovalRequested {
            thread_id: tid("kid asks"),
            approval_id: ApprovalId("x".into()),
            call_id: None,
            tool_name: "Bash".into(),
            input_summary: "cat secret".into(),
            input_json: r#"{"command":"cat secret"}"#.into(),
        }));
        assert_eq!(rows(), now("Asks to run a command"));
        // Nor what a question is about.
        phone.hear(NetMsg::Event(Event::ApprovalResolved {
            approval_id: ApprovalId("x".into()),
            decision: ApprovalDecision::AllowOnce,
            thread_id: tid("kid asks"),
        }));
        phone.hear(NetMsg::Event(Event::ApprovalRequested {
            thread_id: tid("kid asks"),
            approval_id: ApprovalId("y".into()),
            call_id: None,
            tool_name: "AskUserQuestion".into(),
            input_summary: String::new(),
            input_json: "{}".into(),
        }));
        phone.hear(NetMsg::Event(Event::QuestionAsked {
            thread_id: tid("kid asks"),
            approval_id: ApprovalId("y".into()),
            questions: vec![bunshn_protocol::Question {
                header: String::new(),
                question: "Is the key sk-1 still right?".into(),
                options: vec![],
                multi_select: false,
                allow_other: true,
            }],
        }));
        assert_eq!(rows(), now("Asks a question"));
        // The tasks of a thread that the desktop wrote to show too, until the turn ends.
        phone.hear(turns("asks", Idle));
        phone.hear(turns("kid asks", Idle));
        phone.hear(plans("new", 2, 5));
        assert_eq!(rows().2[0], row("new", "Plan 3 of 5"));
        assert_eq!(core.glance().lead, None);
        phone.hear(ended("new"));
        assert_eq!(rows().2[0], row("new", "Working"));
        // It never claims to be current.
        assert_eq!(core.glance().heard, None);
        phone.hear(gone());
        assert!(core.glance().heard.is_some());
        // Nor that nothing goes on, and nothing at all once it turns the phone away.
        phone.hear(NetMsg::Online(Some(Snapshot::default()), vec![]));
        let quiet = core.glance();
        assert_eq!((quiet.rows, quiet.heard, quiet.known), (vec![], None, true));
        phone.hear(gone());
        let quiet = core.glance();
        assert!(quiet.known && quiet.heard.is_some());
        phone.hear(NetMsg::Offline(Link::Unknown));
        assert!(!core.glance().known);
    }

    fn kid(id: &str, parent: &str, status: ThreadStatus) -> NetMsg {
        NetMsg::Event(Event::ThreadUpdated(Thread {
            status,
            parent_id: Some(tid(parent)),
            origin: Some(ThreadOrigin::Agent),
            title: format!("Kid {id}"),
            ..thread(id, "p", 6)
        }))
    }

    pub(crate) fn step(thread: &str, call: &str, name: &str, input: &str) -> NetMsg {
        NetMsg::Event(Event::ToolCallStarted {
            thread_id: tid(thread),
            call_id: call.into(),
            name: name.into(),
            input_summary: String::new(),
            input_json: input.into(),
        })
    }

    #[test]
    fn a_helper_that_works_on_after_its_turn_stays_below() {
        use ThreadStatus::{Idle, Working};
        let phone = Phone::new(vec![]);
        let below = || phone.core.glance().lead.map(|l| l.below);
        phone.begins("a", "one");
        phone.hear(step("a", "h", "Task", r#"{"description":"Look"}"#));
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::HelperChanged {
            thread_id: tid("a"),
            helper: bunshn_protocol::HelperNow {
                call_id: "h".into(),
                line: "Reading".into(),
                said: false,
                rev: 1,
            },
        }));
        phone.hear(kid("k1", "a", Working));
        phone.hear(ended("a"));
        phone.hear(turns("a", Idle));
        assert_eq!(below(), Some("1 helper below".into()));
        phone.hear(NetMsg::Event(Event::ToolCallFinished {
            thread_id: tid("a"),
            call_id: "h".into(),
            ok: true,
            output_excerpt: String::new(),
        }));
        assert_eq!(below(), Some(String::new()));
    }

    #[test]
    fn live_progress_stays_while_sub_threads_work_and_through_their_reports() {
        use ThreadStatus::{Idle, NeedsYou, Working};
        let phone = Phone::new(vec![]);
        let says = || {
            let lead = phone.core.glance().lead;
            lead.map(|l| (l.text, l.below, l.since.is_some()))
        };
        let is = |text: &str, below: &str| Some((text.to_owned(), below.to_owned(), true));
        phone.begins("a", "one");
        assert_eq!(says(), is("Working", ""));
        phone.hear(step("a", "s", "Bash", r#"{"command":"cargo test"}"#));
        assert_eq!(says(), is("Running cargo test", ""));
        phone.hear(step("a", "h", "Task", r#"{"description":"Look"}"#));
        phone.hear(kid("k1", "a", Working));
        phone.hear(kid("k2", "a", Working));
        let below = "2 sub-threads, 1 helper below";
        assert_eq!(says(), is("Running cargo test", below));
        assert_eq!(phone.core.glance().below, 3);
        // A plan goes before the steps.
        phone.hear(plans("a", 1, 5));
        assert_eq!(says(), is("Plan 2 of 5 · Task 2", below));

        // Its own turn is over: it still counts, on the widget too.
        phone.hear(ended("a"));
        phone.hear(turns("a", Idle));
        assert_eq!(says(), is("2 sub-threads at work", ""));
        assert_eq!(phone.glance(), ("a".into(), 0, 0, 1, 0));
        let row = phone.core.glance().rows.remove(0);
        let look = (row.text.as_str(), row.kind, row.mark);
        let kind = Some(WorkerKind::SubThread);
        assert_eq!(look, ("2 sub-threads at work", kind, LineMark::Waits));

        // One asks: that is said, in words that name no command.
        phone.hear(kid("k1", "a", NeedsYou));
        phone.hear(NetMsg::Event(Event::ApprovalRequested {
            thread_id: tid("k1"),
            approval_id: ApprovalId("x".into()),
            call_id: None,
            tool_name: "Bash".into(),
            input_summary: "cat secret".into(),
            input_json: r#"{"command":"cat secret"}"#.into(),
        }));
        let lead = phone.core.glance().lead.unwrap();
        assert_eq!(lead.text, "Needs you · Kid k1 asks to run a command");
        // The other sub-thread still works: it leads, so there are no others.
        let g = phone.core.glance();
        assert_eq!((g.working, g.others, g.needs_you), (1, 0, 1));
        phone.hear(NetMsg::Event(Event::ApprovalResolved {
            approval_id: ApprovalId("x".into()),
            decision: ApprovalDecision::AllowOnce,
            thread_id: tid("k1"),
        }));

        // Both end, and the report of the last starts the next turn.
        phone.hear(kid("k1", "a", Idle));
        phone.hear(kid("k2", "a", Idle));
        assert_eq!(says(), None);
        let report = bunshn_protocol::ChildReport {
            title: "k2",
            id: "k2",
            ok: true,
            reply: Some("Done."),
            ..Default::default()
        };
        phone.hear(said("a", &report.to_string(), None));
        phone.hear(turns("a", Working));
        assert_eq!(says(), is("Working", ""));
        // It ends when nothing works any more.
        phone.hear(ended("a"));
        phone.hear(turns("a", Idle));
        assert_eq!((says(), phone.glance().3), (None, 0));
        // A sub-thread that others start much later does not bring it back.
        lock(&phone.core.inner).live().later(120_000);
        phone.hear(kid("k1", "a", Working));
        assert_eq!(says(), None);
    }

    /// Written to from here, and its turn is over.
    fn rests() -> Phone {
        let phone = Phone::new(vec![]);
        phone.begins("a", "one");
        phone.hear(ended("a"));
        phone.hear(turns("a", ThreadStatus::Idle));
        phone
    }

    impl Phone {
        fn lead(&self) -> Option<String> {
            self.core.glance().lead.map(|l| l.text)
        }

        fn later(&self) {
            lock(&self.core.inner).live().later(120_000);
        }
    }

    #[test]
    fn live_progress_ends_when_the_computer_turns_the_phone_away() {
        use ThreadStatus::Working;
        // The computer in use, and one that is not on screen.
        for beside in [false, true] {
            let (phone, [a, b]) = two();
            let computer = if beside { &b } else { &a };
            let hear = |msg| match beside {
                true => search::hear_beside(&phone, &b, msg),
                false => phone.hear(msg),
            };
            let _asks = search::beside(&phone, &b, list(&[("x", Working)]));
            hear(list(&[("x", Working)]));
            let mut me = lock(&phone.core.inner);
            let live = me.live.get_mut(computer).unwrap();
            live.wrote(&to("x"), "one");
            drop(me);
            hear(said("x", "one", None));
            hear(turns("x", Working));
            hear(gone());
            assert!(phone.lead().is_some(), "only away");
            // Once may be a token that was swapped at this moment.
            hear(NetMsg::Offline(Link::Unknown));
            let now = phone.core.glance();
            assert_eq!((now.lead, now.working, now.below), (None, 0, 0));
            assert!(now.refused);
            hear(NetMsg::Online(None, vec![]));
            assert!(phone.lead().is_some(), "it was that");
            // After a second time it does not come back with the connection.
            hear(NetMsg::Offline(Link::Unknown));
            hear(NetMsg::Offline(Link::Unknown));
            hear(list(&[("x", Working)]));
            assert_eq!(phone.lead(), None);
        }
    }

    #[test]
    fn live_progress_does_not_come_back_with_what_begins_much_later() {
        let timer = "[Bunshn] Continue where you left off.";
        let begins = NetMsg::Event(Event::TurnStarted {
            thread_id: tid("a"),
            turn_id: TurnId("u".into()),
        });
        for first in [said("a", timer, None), begins] {
            let phone = rests();
            phone.later();
            phone.hear(first);
            phone.hear(turns("a", ThreadStatus::Working));
            assert_eq!(phone.lead(), None);
        }
        // At once it is what the user waits for.
        let phone = rests();
        phone.hear(said("a", timer, None));
        phone.hear(turns("a", ThreadStatus::Working));
        assert_eq!(phone.lead().as_deref(), Some("Working"));
    }

    #[test]
    fn live_progress_is_not_held_by_a_fork_or_a_side_chat() {
        for origin in [ThreadOrigin::Fork, ThreadOrigin::Side] {
            let phone = rests();
            phone.hear(NetMsg::Event(Event::ThreadUpdated(Thread {
                status: ThreadStatus::NeedsYou,
                parent_id: Some(tid("a")),
                origin: Some(origin),
                ..thread("x", "p", 6)
            })));
            phone.hear(NetMsg::Event(wants_of("x", "1", "make")));
            assert_eq!(phone.lead(), None, "{origin:?}");
        }
    }

    #[test]
    fn live_progress_follows_a_sub_thread_through_its_limit() {
        use ThreadStatus::{Idle, Working};
        let phone = rests();
        phone.hear(kid("k", "a", Working));
        let limit = |resume_at| {
            NetMsg::Event(Event::LimitStopChanged {
                thread_id: tid("k"),
                stop: Some(bunshn_protocol::LimitStop {
                    thread_id: tid("k"),
                    name: "5-hour".into(),
                    resets_at: Some(0),
                    resume_at,
                    held: false,
                    tries: 0,
                }),
            })
        };
        phone.hear(limit(Some(0)));
        phone.hear(kid("k", "a", Idle));
        phone.later();
        phone.hear(plans("b", 1, 2));
        let words = "Sub-thread: 5-hour limit · goes on Thu 02:00";
        assert_eq!(phone.lead().as_deref(), Some(words));
        assert_eq!(phone.glance().3, 1);
        // Until the user has it go on, nothing works.
        phone.hear(limit(None));
        assert_eq!(phone.lead(), None);
    }

    /// Only the open thread and its own sub-threads are loaded, and a page comes before its turns.
    #[test]
    fn how_a_sub_thread_ended_is_not_guessed() {
        use ThreadStatus::Idle;
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let made = |id: &str, up: &str| match kid(id, up, Idle) {
            NetMsg::Event(Event::ThreadUpdated(t)) => {
                phone.hear(NetMsg::Event(Event::ThreadCreated(t)))
            }
            _ => unreachable!(),
        };
        for n in 0..5 {
            made(&format!("k{n}"), "a");
        }
        made("deep", "k0");
        let state = |id: &str| {
            let rows = phone.core.work(0).rows.into_iter();
            let mut its = rows.map(|r| r.worker).filter(|w| w.id == id);
            its.next().unwrap().state
        };
        lock(&phone.core.inner).state.logs.remove(&tid("deep"));
        assert_eq!(state("deep"), WorkerState::Ended);
        let cards = phone.workers();
        assert_eq!(cards.len(), 5);
        assert!(
            cards
                .iter()
                .all(|w| w.state == WorkerState::Ended && !w.folds)
        );

        let ends = |ok| {
            let turn = log::tests::turn(Some(ok), false);
            let mut me = lock(&phone.core.inner);
            let log = me.state.logs.get_mut(&tid("k0")).unwrap();
            log.current = true;
            log.turns(&[turn]);
        };
        ends(true);
        assert_eq!(state("k0"), WorkerState::Done);
        ends(false);
        assert_eq!(state("k0"), WorkerState::Failed);
        ends(true);
        // A whole list came: what is loaded may have missed how the latest turn ended.
        let all = lock(&phone.core.inner).state.threads.clone();
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: all,
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(snapshot), vec![]));
        assert_eq!(state("k0"), WorkerState::Ended);
    }

    #[test]
    fn live_progress_and_the_widget_say_rounds_and_limits() {
        use ThreadStatus::{Idle, Working};
        let phone = Phone::new(vec![]);
        let lead = || phone.core.glance().lead.map(|l| (l.text, l.since));
        let row = || {
            let r = phone.core.glance().rows.remove(0);
            (format!("{}{}", r.before, r.text), r.mark)
        };
        phone.begins("a", "one");
        let round = bunshn_protocol::GoalRound {
            number: 4,
            started_at: 9,
            ended_at: None,
            tokens: 0,
            reason: String::new(),
        };
        phone.hear(NetMsg::Event(Event::GoalChanged {
            thread_id: tid("a"),
            goal: Some(bunshn_protocol::Goal {
                thread_id: tid("a"),
                text: "all green".into(),
                status: bunshn_protocol::GoalStatus::Working,
                cap: Default::default(),
                rounds: vec![round],
                cents: 0,
                tokens: 0,
            }),
        }));
        phone.hear(step("a", "s", "Bash", r#"{"command":"cargo test"}"#));
        let words = "Round 4 of 25 · Running cargo test";
        assert_eq!(lead(), Some((words.into(), Some(9))));
        // No single step on the widget.
        assert_eq!(row(), ("Round 4 of 25".into(), LineMark::Works));
        phone.hear(step("a", "h", "Task", r#"{"description":"Look"}"#));
        assert_eq!(row().0, "Round 4 of 25 · 1 helper");

        // A limit ends the turn; the server goes on with it at 02:00 by the phone's clock.
        phone.hear(ended("a"));
        phone.hear(turns("a", Idle));
        let limit = |resume_at| {
            NetMsg::Event(Event::LimitStopChanged {
                thread_id: tid("a"),
                stop: Some(bunshn_protocol::LimitStop {
                    thread_id: tid("a"),
                    name: "5-hour".into(),
                    resets_at: Some(0),
                    resume_at,
                    held: false,
                    tries: 0,
                }),
            })
        };
        phone.hear(limit(Some(0)));
        let words = "5-hour limit · goes on Thu 02:00";
        assert_eq!(lead(), Some((words.into(), None)));
        assert_eq!(row(), (words.into(), LineMark::Limit));
        assert_eq!(phone.glance().3, 1);
        phone.hear(said("a", "[Bunshn] Continue where you left off.", None));
        phone.hear(turns("a", Working));
        assert_eq!(phone.glance().3, 1);
        phone.hear(ended("a"));
        phone.hear(turns("a", Idle));
        // Until the user has it go on, nothing works.
        phone.hear(limit(None));
        assert_eq!((lead(), phone.core.glance().rows.len()), (None, 0));
    }

    /// Titles of before the app started may still be on the widget.
    #[test]
    fn a_computer_that_turns_the_phone_away_at_once_is_told_to_the_widget() {
        let phone = Phone::start(folder());
        let told = || *phone.told.5.lock().unwrap();
        let before = told();
        phone.hear(gone());
        assert_eq!(told(), before);
        phone.hear(NetMsg::Offline(Link::Unknown));
        let now = phone.core.glance();
        assert!(now.refused && !now.known);
        assert_eq!(told(), before + 1);
    }

    /// A computer with an orchestrator and the project "Shop", with a thread by Codex.
    fn with_orchestrator() -> Phone {
        let phone = Phone::start(folder());
        let mut orchestrator = thread("o", ORCHESTRATOR_PROJECT, 1);
        orchestrator.title = "Orchestrator".into();
        let mut kid = thread("kid", ORCHESTRATOR_PROJECT, 9);
        kid.parent_id = Some(tid("o"));
        let mut a = thread("a", "p", 2);
        a.provider = Provider::Codex;
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![kid, a, orchestrator],
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(snapshot), vec![]));
        phone.asked();
        phone
    }

    #[test]
    fn quick_dictation_goes_to_the_orchestrator_or_a_new_thread() {
        let phone = with_orchestrator();
        let core = &phone.core;
        core.quick_open();
        let quick = core.quick().unwrap();
        assert_eq!(
            (&*quick.orchestrator, quick.reaches_all),
            ("Orchestrator", true)
        );
        assert_eq!(
            (&*quick.computer_name, &*quick.mode),
            ("aa.local", "Default")
        );
        let places: Vec<_> = core
            .quick_places()
            .into_iter()
            .map(|p| (p.id, p.on))
            .collect();
        assert_eq!(places, [(String::new(), true), ("p".to_owned(), false)]);

        // This one time it is a new thread, with another mode. No message box changes.
        core.quick_place("p".into());
        core.pick(
            Part::Mode,
            serde_json::to_string(&PermissionMode::Plan).unwrap(),
        );
        let quick = core.quick().unwrap();
        assert_eq!((&*quick.orchestrator, &*quick.project), ("", "Shop"));
        assert_eq!((&*quick.harness, &*quick.mode), ("codex", "Plan"));
        assert!(lock(&core.inner).state.unsent.is_empty());
        assert!(core.chat(Detail::ShowAll).is_none());
        // It never asks for the orchestrator: that would make one.
        let (asked, _) = phone.asked();
        assert!(!asked.iter().any(|r| matches!(r, Request::Orchestrator)));

        core.quick_open();
        assert_eq!(core.quick().unwrap().orchestrator, "Orchestrator");
        core.quick_close();
        // Without one.
        phone.hear(NetMsg::Event(Event::ThreadDeleted {
            thread_id: tid("o"),
        }));
        core.quick_open();
        assert_eq!(core.quick().unwrap().project, "Shop");
    }

    impl Phone {
        /// Send words to where the sheet points. `answer`: what the computer says to each request
        /// that sends; `None` hangs up.
        fn quick(&self, text: &str, answer: impl Fn(&Request) -> Option<Reply>) -> QuickEnd {
            self.core.quick_open();
            let to = self.core.quick_fix().unwrap();
            self.core.quick_close();
            self.quick_to(to, text, answer)
        }

        fn quick_to(
            &self,
            to: quick::Fixed,
            text: &str,
            answer: impl Fn(&Request) -> Option<Reply>,
        ) -> QuickEnd {
            let server = async {
                loop {
                    let (id, req) = self.requests.recv().await.unwrap();
                    match req {
                        Request::SendPrompt { .. }
                        | Request::QueuePrompt { .. }
                        | Request::StartThread(_) => match answer(&req) {
                            Some(reply) => self.hear(NetMsg::Response(id, reply)),
                            None => self.hear(gone()),
                        },
                        _ => {}
                    }
                }
            };
            let sent = self.core.quick_send(to, text.into());
            smol::block_on(smol::future::or(sent, server))
        }
    }

    #[test]
    fn quick_dictation_leaves_the_message_boxes_alone() {
        let phone = with_orchestrator();
        let core = &phone.core;
        core.open("o".into());
        core.typed("half written".into());
        let end = phone.quick("do it", |req| {
            let to = |t: &ThreadId, text: &str| (t.0.as_str(), text) == ("o", "do it");
            assert!(matches!(req, Request::SendPrompt { thread_id, text } if to(thread_id, text)));
            Some(Ok(Response::Ok))
        });
        assert_eq!((end, &*core.text()), (QuickEnd::Sent, "half written"));
        // It counts as written on this phone.
        phone.hear(said("o", "do it", None));
        phone.hear(NetMsg::Event(Event::ThreadUpdated(Thread {
            status: ThreadStatus::NeedsYou,
            ..thread("o", ORCHESTRATOR_PROJECT, 5)
        })));
        // It asks something: the words answer nothing, they wait for the end of the turn.
        let end = phone.quick("and this", |req| {
            assert!(matches!(req, Request::QueuePrompt { .. }), "{req:?}");
            Some(Ok(Response::Ok))
        });
        assert_eq!(end, QuickEnd::Sent);
    }

    #[test]
    fn quick_dictation_that_is_not_sent_stays_as_a_draft() {
        let phone = with_orchestrator();
        let core = &phone.core;
        core.quick_open();
        let to = core.quick_fix().unwrap();
        core.quick_close();
        let key = |to: &MessageTo| key(to);
        // Gone when it is to be sent: it does not go anywhere else by itself.
        phone.hear(NetMsg::Event(Event::ThreadDeleted {
            thread_id: tid("o"),
        }));
        let end = phone.quick_to(to, "do it", |req| panic!("{req:?}"));
        let new = MessageTo::New(ProjectId("p".into()));
        let draft = QuickEnd::Draft {
            why: "What it was for is gone".into(),
            key: key(&new),
        };
        assert_eq!(end, draft);
        core.open_unsent(key(&new));
        assert_eq!(core.text(), "do it");

        // Refused, or without an answer.
        let phone = with_orchestrator();
        let end = phone.quick("one", |_| {
            Some(Err(ProtoError {
                code: ErrorCode::BadRequest,
                message: "No".into(),
            }))
        });
        let there = key(&MessageTo::Thread(tid("o")));
        assert!(matches!(end, QuickEnd::Draft { why, key } if why == "No" && key == there));
        let end = phone.quick("two", |_| None);
        assert!(matches!(end, QuickEnd::Draft { key, .. } if key == there));
        phone.core.open("o".into());
        assert_eq!(phone.core.text(), "two\none");
    }

    #[test]
    fn quick_dictation_waits_for_its_computer() {
        let phone = with_orchestrator();
        let core = &phone.core;
        core.quick_open();
        let to = core.quick_fix().unwrap();
        // An older computer: it has answered and said nothing of messages.
        phone.hear(NetMsg::Response(0, Ok(Response::Ok)));
        phone.hear(gone());
        phone.asked();
        let sent = core.quick_send(to.clone(), "do it".into());
        let server = async {
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(phone.requests.try_recv().is_err());
            phone.hear(NetMsg::Online(None, vec![]));
            loop {
                let (id, req) = phone.requests.recv().await.unwrap();
                if matches!(req, Request::SendPrompt { .. }) {
                    phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
                }
            }
        };
        assert_eq!(
            smol::block_on(smol::future::or(sent, server)),
            QuickEnd::Sent
        );
        // Another computer never gets it.
        lock(&core.inner).computer = "other".into();
        let end = smol::block_on(core.quick_send(to, "do it".into()));
        assert!(matches!(end, QuickEnd::Draft { key, .. } if key.is_empty()));
        assert!(phone.asked().0.is_empty());
    }

    #[test]
    fn a_new_thread_begun_on_the_computer_is_finished_here() {
        let begun = |text: &str| Unsent {
            to: MessageTo::New(ProjectId("p".into())),
            text: text.into(),
            setup: Some(ThreadSetup {
                provider: Provider::Codex,
                model: None,
                permission_mode: PermissionMode::Plan,
                effort: None,
                worktree: true,
                base: Some("dev".into()),
            }),
            files: vec![],
        };
        let phone = Phone::new(vec![begun("fix the")]);
        let core = &phone.core;
        let key = match &core.threads(false, false, false)[0] {
            ListItem::Unsent { key, text } if text == "fix the" => key.clone(),
            other => panic!("{other:?}"),
        };
        core.open_unsent(key.clone());
        let chat = phone.chat();
        assert_eq!((&chat.key, &*chat.thread_id), (&key, ""));
        assert_eq!((&*chat.title, &*chat.project), ("", "Shop"));
        let setup = chat.setup.unwrap();
        assert_eq!((&*setup.agent, &*setup.mode), ("Codex · Default", "Plan"));
        assert_eq!(setup.checkout, "New worktree from dev");
        assert_eq!(core.text(), "fix the");

        // Its first message makes it, as set up on the computer, and shows at once.
        let send = || {
            core.send();
            assert_eq!(core.text(), "");
            let chat = phone.chat();
            assert_eq!((chat.status, chat.setup), (Status::Working, None));
            assert_eq!(phone.items(), [user("fix the tests")]);
            phone.asked()
        };
        phone.asked();
        core.typed("fix the tests".into());
        let (asked, id) = send();
        let whole = begun("fix the tests");
        let start = Request::StartThread(whole.clone());
        assert_eq!(asked, [Request::SetUnsent(whole), start.clone()]);

        // The server refuses: everything is as before.
        let message = "no such branch".to_owned();
        let code = ErrorCode::BadRequest;
        phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
        let chat = phone.chat();
        assert_eq!(
            (chat.status, &*chat.error),
            (Status::Idle, "no such branch")
        );
        assert!(chat.items.is_empty());
        assert_eq!(core.text(), "fix the tests");

        // It works. What is typed meanwhile waits, and is for the new thread.
        let (asked, id) = send();
        assert_eq!(asked, [start]);
        core.typed("and the docs".into());
        core.send();
        assert_eq!(core.text(), "and the docs");
        core.save();
        phone.asked();
        let made = Response::Thread(thread("new", "p", 3));
        phone.hear(NetMsg::Response(id, Ok(made)));
        let chat = phone.chat();
        assert_eq!((&*chat.thread_id, chat.setup), ("new", None));
        assert_eq!(phone.items(), [user("fix the tests")]);
        assert_eq!(core.text(), "and the docs");
        let unsent = |i: &ListItem| matches!(i, ListItem::Unsent { .. });
        assert!(!core.threads(false, false, false).iter().any(unsent));
        let (asked, _) = phone.asked();
        let emptied = Unsent::nothing(begun("").to);
        for u in [text(to("new"), "and the docs"), emptied] {
            assert!(asked.contains(&Request::SetUnsent(u)));
        }
    }

    #[test]
    fn a_message_is_not_lost_with_its_connection() {
        // The server keeps "do it" until it has the message, and `left` of it after that.
        let after_a_drop = |left: Vec<Unsent>| {
            let phone = Phone::new(vec![]);
            let core = &phone.core;
            core.open("a".into());
            core.typed("do it".into());
            core.send();
            let (asked, _) = phone.asked();
            let (thread_id, message) = (tid("a"), text(to("a"), "do it"));
            let prompt = Request::SendPrompt {
                thread_id,
                text: "do it".into(),
            };
            assert!(asked.ends_with(&[Request::SetUnsent(message.clone()), prompt]));
            phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(message)));
            phone.hear(gone());
            assert_eq!(core.text(), "do it");
            phone.hear(NetMsg::Online(None, left));
            core.text()
        };
        assert_eq!(after_a_drop(vec![text(to("a"), "do it")]), "do it");
        assert_eq!(after_a_drop(vec![]), "");

        // Two messages come back in the order they were sent. Without a connection nothing goes.
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        for text in ["one", "two"] {
            phone.core.typed(text.into());
            phone.core.send();
        }
        phone.core.typed("three".into());
        phone.hear(gone());
        phone.asked();
        phone.core.send();
        assert_eq!(phone.core.text(), "one\ntwo\nthree");
        assert!(phone.asked().0.is_empty());
    }

    #[test]
    fn a_message_waits_while_the_agent_works() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        let say = |text: &str| {
            core.typed(text.into());
            core.send();
            assert_eq!(core.text(), "");
            phone.asked().0.pop().unwrap()
        };
        let queue = |text: &str| Request::QueuePrompt {
            thread_id: tid("a"),
            text: text.into(),
        };
        core.open("a".into());
        // The first one is still on its way: the agent does not work yet, but will.
        assert!(matches!(say("one"), Request::SendPrompt { .. }));
        assert_eq!(say("two"), queue("two"));
        let mut busy = thread("a", "p", 3);
        busy.status = ThreadStatus::Working;
        phone.hear(NetMsg::Event(Event::ThreadUpdated(busy)));
        assert_eq!(say("three"), queue("three"));
        let waits = |id, text: &str| QueuedPrompt {
            thread_id: tid("a"),
            id,
            text: text.into(),
            user: true,
        };
        let changed = |prompts| {
            let thread_id = tid("a");
            phone.hear(NetMsg::Event(Event::QueueChanged { thread_id, prompts }));
            phone.chat().queued.into_iter().map(|q| q.text)
        };
        let queued = changed(vec![waits(1, "two"), waits(2, "three")]);
        assert!(queued.eq(["two", "three"]));

        // Taken back to be changed, it goes before what is typed since; else it is gone.
        core.typed("four".into());
        core.unqueue(1, true);
        let (asked, id) = phone.asked();
        let cancel = |id| Request::CancelQueuedPrompt {
            thread_id: tid("a"),
            id,
        };
        assert_eq!(asked, [cancel(1)]);
        assert_eq!(core.text(), "four");
        phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert_eq!(core.text(), "two\nfour");
        assert!(changed(vec![waits(2, "three")]).eq(["three"]));
        phone.asked();
        core.unqueue(2, false);
        let (asked, id) = phone.asked();
        assert_eq!(asked, [cancel(2)]);
        phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert_eq!(core.text(), "two\nfour");
        assert_eq!(changed(vec![]).count(), 0);
    }

    #[test]
    fn a_sub_threads_report_is_not_what_the_user_said() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let report = bunshn_protocol::ChildReport {
            title: "Review",
            id: "01890a5d-ac96-774b-bcce-b302099a8057",
            ok: true,
            reply: Some("## Done\n| A | B |\n|---|---|\n| x | y |"),
            ..Default::default()
        };
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id: tid("a"),
            role: Role::User,
            text: report.to_string(),
            message_id: None,
        }));
        let [Item::Report { card }] = &phone.items()[..] else {
            panic!("{:?}", phone.items());
        };
        assert_eq!((&*card.title, &*card.line), ("Review", "Done"));
        assert_eq!(card.thread_id, None);
    }

    #[test]
    fn attached_files_show_by_their_names() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let files = [
            r"C:\data\attachments\a\1\shot.png".to_owned(),
            "/x/2/b.txt".into(),
        ];
        let full = bunshn_protocol::with_attachments(&files, "look");
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id: tid("a"),
            role: Role::User,
            text: full.clone(),
            message_id: None,
        }));
        let said = phone.items();
        assert_eq!(said, [user(&full)]);
        let Item::User { text, files, .. } = &said[0] else {
            panic!("{said:?}");
        };
        let files: Vec<_> = files.iter().map(|f| (&*f.name, f.picture)).collect();
        assert_eq!(
            (&**text, files),
            ("look", vec![("shot.png", true), ("b.txt", false)])
        );
        let waits = QueuedPrompt {
            thread_id: tid("a"),
            id: 1,
            text: full.clone(),
            user: true,
        };
        phone.hear(NetMsg::Event(Event::QueueChanged {
            thread_id: tid("a"),
            prompts: vec![waits],
        }));
        assert_eq!(
            phone.chat().queued[0].text,
            "\u{1f4ce} shot.png, b.txt look"
        );
        // Taken back to be changed, its files go with it.
        phone.asked();
        phone.core.unqueue(1, true);
        let (_, id) = phone.asked();
        phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert_eq!(phone.core.text(), "look");
        let files = phone.chat().files;
        let names: Vec<_> = files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["shot.png", "b.txt"]);
    }

    #[test]
    fn what_happened_while_the_phone_was_away_is_told() {
        let phone = Phone::new(vec![]);
        let told = || std::mem::take(&mut *phone.told.0.lock().unwrap());
        let is = |id: &str, status| Thread {
            status,
            ..thread(id, "p", 3)
        };
        let mut kid = is("kid", ThreadStatus::Working);
        kid.parent_id = Some(tid("a"));
        for t in [is("a", ThreadStatus::Working), kid.clone()] {
            phone.hear(NetMsg::Event(Event::ThreadCreated(t)));
        }
        phone.hear(gone());
        kid.status = ThreadStatus::Idle;
        let threads = vec![
            is("a", ThreadStatus::Idle),
            is("b", ThreadStatus::NeedsYou),
            is("asks", ThreadStatus::NeedsYou),
            is("new", ThreadStatus::Idle),
            is("busy", ThreadStatus::Working),
            kid,
        ];
        let now = Snapshot {
            projects: vec![project("p", "Shop")],
            threads,
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(now.clone()), vec![]));
        // Those that ask something are told once the computer has said what.
        assert_eq!(told(), [("a".to_owned(), false)]);
        for (id, req) in std::iter::from_fn(|| phone.requests.try_recv().ok()) {
            if matches!(req, Request::GetTimelinePage { .. }) {
                phone.hear(NetMsg::Response(id, Ok(page(vec![]))));
            }
        }
        let news = [("asks", true), ("b", true)];
        let mut all = told();
        all.sort();
        assert_eq!(all, news.map(|(id, needs_you)| (id.to_owned(), needs_you)));
        assert!(
            phone
                .told
                .1
                .lock()
                .unwrap()
                .iter()
                .all(|c| *c == "aa".repeat(32))
        );
        lock(&phone.core.inner).state = State::default();
        phone.hear(NetMsg::Online(Some(now), vec![]));
        assert_eq!(told(), [], "the first list is no news");
    }

    #[test]
    fn a_thread_that_no_longer_asks_is_told() {
        let phone = Phone::new(vec![]);
        let told = || std::mem::take(&mut *phone.told.2.lock().unwrap()).len();
        // The first list, though nothing waits: an earlier run of the app may have said so.
        assert_eq!(told(), 1);
        let is = |status| {
            let t = Thread {
                status,
                ..thread("a", "p", 3)
            };
            phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
        };
        is(ThreadStatus::NeedsYou);
        assert_eq!((told(), phone.outdated(&["a/"])), (1, vec![]));
        is(ThreadStatus::NeedsYou);
        assert_eq!(told(), 0);
        // Answered on the computer.
        is(ThreadStatus::Working);
        assert_eq!((told(), phone.outdated(&["a/"])), (1, vec!["a/".into()]));
    }

    #[test]
    fn typing_on_the_computer_shows_here() {
        let phone = Phone::new(vec![text(to("a"), "half")]);
        phone.core.open("a".into());
        let before = phone.chat().refilled;
        let theirs = text(to("a"), "half a day");
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(theirs)));
        assert!(phone.chat().refilled > before);
        assert_eq!(phone.core.text(), "half a day");
        // Leaving saves what is typed here.
        phone.asked();
        phone.core.typed("half a week".into());
        phone.core.leave();
        let saved = Request::SetUnsent(text(to("a"), "half a week"));
        assert_eq!(phone.asked().0, [saved]);
    }

    #[test]
    fn only_what_is_on_screen_is_followed() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        // What it told the computer to send since the last look.
        let follows = || -> Vec<Vec<String>> {
            let all = std::iter::from_fn(|| phone.requests.try_recv().ok());
            let follow = |(_, r)| match r {
                Request::Follow { threads, terminals } => {
                    assert!(terminals.is_empty());
                    Some(threads.into_iter().map(|t| t.0).collect())
                }
                _ => None,
            };
            all.filter_map(follow).collect()
        };
        let none: Vec<String> = vec![];
        // In the thread list no text shows.
        assert_eq!(follows(), std::slice::from_ref(&none));
        core.open("a".into());
        assert_eq!(follows(), [["a"]]);
        // A sub-thread has a card there.
        let kid = Thread {
            parent_id: Some(tid("a")),
            ..thread("k", "p", 3)
        };
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid)));
        assert_eq!(follows(), [["a", "k"]]);
        phone.hear(NetMsg::Event(Event::ThreadUpdated(thread("b", "p", 4))));
        assert_eq!(follows(), Vec::<Vec<String>>::new());
        // A new connection knows nothing of it.
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(follows(), [["a", "k"]]);
        // With the app closed no text and no output has to come.
        core.watch_command("a".into(), None);
        // What was followed and which chats were asked for, since the last look.
        let looked = || {
            let (mut followed, mut chats) = (vec![], vec![]);
            while let Ok((id, r)) = phone.requests.try_recv() {
                match r {
                    Request::Follow { threads, terminals } => {
                        let threads = threads.into_iter().map(|t| t.0).collect::<Vec<_>>();
                        followed.push((threads, terminals.len()));
                    }
                    Request::GetTimelinePage { thread_id, .. } => {
                        chats.push(thread_id.0);
                        phone.hear(NetMsg::Response(id, Ok(page(vec![]))));
                    }
                    _ => {}
                }
            }
            (followed, chats)
        };
        let all = || vec!["a".to_owned(), "k".to_owned()];
        phone.hear(turns("a", ThreadStatus::Working));
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(looked().0.last(), Some(&(all(), 1)));
        core.shown(false);
        assert_eq!(looked().0, [(vec![], 0)]);
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(looked().0, [(vec![], 0)]);
        core.shown(true);
        assert_eq!(looked().0, [(all(), 1)]);
        // It finishes while the app is closed: what was streamed of it did not come.
        core.shown(false);
        phone.hear(turns("a", ThreadStatus::Idle));
        looked();
        core.shown(true);
        let (followed, chats) = looked();
        assert_eq!(followed, [(all(), 1)]);
        assert!(chats.contains(&"a".to_owned()), "{chats:?}");
        core.leave_commands();
        core.leave();
        assert_eq!(looked().0.last(), Some(&(vec![], 0)));
    }

    #[test]
    fn files_attached_on_the_computer_stay_with_the_text() {
        use bunshn_protocol::{FileAt, UnsentFile, with_attachments};
        let file = |id: &str| UnsentFile {
            at: FileAt::Upload(id.into()),
            name: format!("{id}.png"),
            size: 3,
        };
        let with = |t: &str, ids: &[&str]| Unsent {
            files: ids.iter().map(|id| file(id)).collect(),
            ..text(to("a"), t)
        };
        let phone = Phone::new(vec![with("look", &["one", "two"])]);
        let core = &phone.core;
        core.open("a".into());
        phone.asked();
        let names = || -> Vec<String> {
            let files = phone.chat().files;
            files.into_iter().map(|f| f.name).collect()
        };
        assert_eq!(names(), ["one.png", "two.png"]);
        core.typed("look here".into());
        core.save();
        let edited = with("look here", &["one", "two"]);
        assert_eq!(phone.asked().0, [Request::SetUnsent(edited)]);
        core.detach(phone.chat().files[0].id.clone());
        let left = with("look here", &["two"]);
        assert_eq!(phone.asked().0, [Request::SetUnsent(left)]);

        // They go with the message, and come back if it is refused.
        core.send();
        assert!(names().is_empty());
        let (asked, id) = phone.asked();
        let send = Request::SendWithFiles {
            files: vec!["two".into()],
            thread_id: tid("a"),
            text: "look here".into(),
            queue: false,
        };
        assert_eq!(asked, [send]);
        let (code, message) = (ErrorCode::BadRequest, "no".to_owned());
        phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
        assert_eq!(
            (names(), core.text()),
            (vec!["two.png".to_owned()], "look here".to_owned())
        );

        // Files alone can be sent too, also those of a message taken out of the queue.
        core.typed(String::new());
        core.send();
        assert!(matches!(
            &phone.asked().0[..],
            [.., Request::SendWithFiles { .. }]
        ));
        let queued = QueuedPrompt {
            thread_id: tid("a"),
            id: 4,
            text: with_attachments(&["/d/1/b.txt".into()], "then this"),
            user: true,
        };
        phone.hear(NetMsg::Event(Event::QueueChanged {
            thread_id: tid("a"),
            prompts: vec![queued],
        }));
        core.unqueue(4, true);
        let (_, id) = phone.asked();
        phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert_eq!(
            (names(), core.text()),
            (vec!["b.txt".to_owned()], "then this".to_owned())
        );
    }

    impl Phone {
        /// A file in the app's cache, and of a photo a smaller one with a location in it.
        fn picked(&self, name: &str, size: usize, photo: bool) -> Picked {
            let path = self.core.dir.join(format!("cache {name}"));
            std::fs::write(&path, vec![b'o'; size]).unwrap();
            let smaller = path.with_extension("small");
            std::fs::write(&smaller, attach::tests::located(20)).unwrap();
            let text = |p: PathBuf| p.to_str().unwrap().to_owned();
            Picked {
                name: name.into(),
                path: text(path),
                size: size as u64,
                smaller: if photo { text(smaller) } else { String::new() },
                no_location: false,
            }
        }

        /// It has its folder for what no computer has, as the app does.
        fn keeps(&self) {
            let mut me = lock(&self.core.inner);
            let Opened { store, here, .. } = Store::open(&self.core.dir);
            assert!(store.is_some());
            (me.store, me.here.0) = (store, here);
            me.open_waiting();
            if me.state.conn == Link::Online {
                let computer = me.computer.clone();
                me.outbox.connected(&computer);
            }
        }

        fn attach(&self, files: Vec<Picked>) {
            let computer = lock(&self.core.inner).computer.clone();
            self.core.attach(computer, self.chat().key, files);
        }

        /// The next upload: files are read on a thread of their own.
        fn upload(&self) -> (u64, String, Vec<u8>) {
            let next = async {
                loop {
                    if let (id, Request::Upload { name, bytes, .. }) =
                        self.requests.recv().await.unwrap()
                    {
                        return (id, name, bytes);
                    }
                }
            };
            let late = async {
                smol::Timer::after(Duration::from_secs(10)).await;
                panic!("no upload");
            };
            smol::block_on(smol::future::or(next, late))
        }

        fn uploaded(&self, id: u64, at: &str) {
            self.hear(NetMsg::Response(id, Ok(Response::Uploaded(at.into()))));
        }

        fn lines(&self) -> Vec<(String, String)> {
            let files = self.chat().files.into_iter();
            files.map(|f| (f.name, f.line)).collect()
        }

        /// What it sent of messages since the last look; the server takes them.
        fn sent(&self) -> Vec<Request> {
            let sends = |r: &Request| {
                matches!(
                    r,
                    Request::SendPrompt { .. }
                        | Request::SendWithFiles { .. }
                        | Request::QueuePrompt { .. }
                        | Request::StartThread(_)
                        | Request::StartWithFiles { .. }
                        | Request::SteerPrompt { .. }
                )
            };
            let mut sent = Vec::new();
            while let Ok((id, req)) = self.requests.try_recv() {
                if sends(&req) {
                    self.hear(NetMsg::Response(id, Ok(Response::Ok)));
                    sent.push(req);
                }
            }
            sent
        }

        fn dictate(&self, send: bool, meanwhile: impl FnOnce()) {
            let words = self
                .core
                .dictate(vec![0; 4], Polish::Verbatim, String::new(), send);
            let server = async {
                loop {
                    let (id, req) = self.requests.recv().await.unwrap();
                    if matches!(req, Request::Transcribe { .. }) {
                        meanwhile();
                        let heard = Response::Text("the words".into());
                        return self.hear(NetMsg::Response(id, Ok(heard)));
                    }
                }
            };
            smol::block_on(smol::future::zip(words, server)).0.unwrap();
        }
    }

    fn with_files(text: &str, files: &[&str]) -> Request {
        Request::SendWithFiles {
            files: files.iter().map(|f| f.to_string()).collect(),
            thread_id: tid("a"),
            text: text.into(),
            queue: false,
        }
    }

    #[test]
    fn picked_files_wait_for_the_computer_also_over_a_restart() {
        let phone = Phone::new(vec![]);
        phone.keeps();
        phone.core.open("a".into());
        phone.hear(gone());
        phone.core.typed("both of".into());
        phone.core.save();
        phone.attach(vec![
            phone.picked("a.log", 3_400_000, false),
            phone.picked("b.txt", 2, false),
        ]);
        let waits = "Waits for computer".to_owned();
        assert_eq!(
            phone.lines(),
            [("a.log".into(), waits.clone()), ("b.txt".into(), waits)]
        );

        // Android ends the app: the files and the text are there when it is back.
        let (dir, computer) = (
            phone.core.dir.clone(),
            lock(&phone.core.inner).computer.clone(),
        );
        lock(&phone.core.inner).store = None;
        let again = Phone::new(vec![]);
        again.hear(gone());
        {
            let mut me = lock(&again.core.inner);
            me.here.0 = Store::open(&dir).here;
            me.take_here();
            me.state.open_store(attach::store(&dir, &computer));
        }
        again.core.open("a".into());
        assert_eq!(again.core.text(), "both of");
        again.hear(NetMsg::Online(None, vec![]));

        // One at a time, and then they are in the message, for every device.
        let (id, name, bytes) = again.upload();
        assert_eq!((&*name, bytes.len()), ("a.log", 3_400_000));
        again.hear(NetMsg::Progress(id, 1_200_000));
        assert_eq!(again.lines()[0].1, "Sending 1.2 of 3.4 MB");
        assert_eq!(again.lines()[1].1, "Waiting");
        // Lost on the way, it goes again.
        again.hear(gone());
        again.hear(NetMsg::Online(None, vec![]));
        let (id, name, _) = again.upload();
        assert_eq!(name, "a.log");
        again.uploaded(id, "one");
        let (id, name, _) = again.upload();
        assert_eq!(name, "b.txt");
        again.uploaded(id, "two");
        assert_eq!(
            again.lines(),
            [
                ("a.log".into(), String::new()),
                ("b.txt".into(), String::new())
            ]
        );
        let saved = again.asked().0;
        let Some(Request::SetUnsent(u)) = saved.last() else {
            panic!("{saved:?}");
        };
        let at = |f: &bunshn_protocol::UnsentFile| f.at.clone();
        let upload = |id: &str| bunshn_protocol::FileAt::Upload(id.into());
        assert_eq!(
            u.files.iter().map(at).collect::<Vec<_>>(),
            [upload("one"), upload("two")]
        );

        // Sent, nothing of them is left on the phone.
        again.core.send();
        let (asked, id) = again.asked();
        assert_eq!(asked, [with_files("both of", &["one", "two"])]);
        let left = || attach::load(&attach::store(&dir, &computer)).len();
        assert_eq!(left(), 2);
        again.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert_eq!(left(), 0);
    }

    #[test]
    fn dictation_takes_the_files_along_as_the_setting_says() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        phone.attach(vec![phone.picked("a.log", 5, false)]);
        let (id, ..) = phone.upload();
        // The words are there first: they wait for the file.
        phone.dictate(true, || {});
        assert_eq!(phone.sent(), []);
        assert_eq!(phone.chat().waits, "Goes when the files are there");
        phone.uploaded(id, "one");
        assert_eq!(phone.sent(), [with_files("the words", &["one"])]);
        assert!(phone.chat().waits.is_empty() && phone.chat().files.is_empty());

        // The setting is off, or there is typed text: they stay side by side.
        phone.attach(vec![phone.picked("b.log", 5, false)]);
        let (id, ..) = phone.upload();
        phone.uploaded(id, "two");
        phone.dictate(false, || {});
        assert_eq!((phone.sent(), core.text()), (vec![], "the words".into()));
        phone.dictate(true, || {});
        assert_eq!(
            (phone.sent(), core.text()),
            (vec![], "the words the words".into())
        );
        core.typed(String::new());
        phone.dictate(true, || {});
        assert_eq!(phone.sent(), [with_files("the words", &["two"])]);

        // What is typed while it waits, or a file that does not arrive, keeps the message here.
        phone.attach(vec![phone.picked("c.log", 5, false)]);
        let (id, ..) = phone.upload();
        phone.dictate(true, || {});
        core.typed("the words, but".into());
        phone.uploaded(id, "three");
        assert_eq!(phone.sent(), []);
        core.typed(String::new());
        phone.attach(vec![phone.picked("d.log", 5, false)]);
        let (id, ..) = phone.upload();
        phone.dictate(true, || {});
        let (code, message) = (ErrorCode::BadRequest, "disk full".to_owned());
        phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
        assert_eq!((phone.sent(), phone.chat().waits), (vec![], String::new()));
        assert!(phone.chat().error.contains("disk full"));
        let failed = phone.chat().files.into_iter().find(|f| f.failed).unwrap();
        core.attach_again(failed.id);
        let (id, ..) = phone.upload();
        phone.uploaded(id, "four");
        assert_eq!(phone.sent(), []);
        core.send();
        assert_eq!(phone.sent(), [with_files("the words", &["three", "four"])]);
    }

    #[test]
    fn a_message_said_offline_goes_with_its_files_when_the_computer_is_back() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.attach(vec![phone.picked("a.log", 5, false)]);
        phone.upload();
        phone.dictate(true, || {});
        phone.hear(gone());
        assert_eq!(phone.chat().waits, "Goes when your computer is back");
        phone.hear(NetMsg::Online(None, vec![]));
        let (id, ..) = phone.upload();
        assert_eq!(phone.sent(), []);
        phone.uploaded(id, "one");
        assert_eq!(phone.sent(), [with_files("the words", &["one"])]);
    }

    #[test]
    fn what_another_app_shares_only_fills_the_draft() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        let share = |name: &str, text: &str| {
            let computer = lock(&core.inner).computer.clone();
            let files = vec![phone.picked(name, 5, false)];
            core.share(computer, phone.chat().key, files, text.into());
        };

        // While words are being written down that go at once, it stays for the next message.
        phone.attach(vec![phone.picked("mine.log", 5, false)]);
        let (id, ..) = phone.upload();
        phone.uploaded(id, "mine");
        phone.dictate(true, || {
            share("shared.log", "");
            let (id, ..) = phone.upload();
            phone.uploaded(id, "shared");
        });
        assert_eq!(phone.sent(), [with_files("the words", &["mine"])]);
        assert_eq!(phone.lines(), [("shared.log".into(), String::new())]);

        // Also while a message waits for its files; and shared words keep that here.
        phone.attach(vec![phone.picked("slow.log", 5, false)]);
        let (id, ..) = phone.upload();
        core.typed("look".into());
        core.send();
        assert!(!phone.chat().waits.is_empty());
        share("more.log", "a link");
        assert_eq!(
            (phone.chat().waits, core.text()),
            (String::new(), "look\na link".into())
        );
        phone.uploaded(id, "slow");
        let (id, ..) = phone.upload();
        phone.uploaded(id, "more");
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(phone.sent(), []);
        // Only the user sends it.
        core.send();
        assert_eq!(
            phone.sent(),
            [with_files("look\na link", &["shared", "slow", "more"])]
        );
    }

    #[test]
    fn a_photo_goes_smaller_without_its_location_or_as_it_is() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.attach(vec![phone.picked("a.heic", 6_200_000, true)]);
        let (id, name, bytes) = phone.upload();
        assert_eq!(name, "a.jpg");
        assert!(!bytes.windows(3).any(|w| w == b"GPS"));
        phone.uploaded(id, "small");
        let photo = || phone.chat().files.remove(0);
        let size = photo().photo.unwrap();
        assert_eq!(size.smaller_is, "0.1 MB · without its location");
        assert_eq!(
            size.original_is,
            "6.2 MB · keeps its location. The agent gets it as a file"
        );

        let picked = phone.picked("b.jpg", 9, true);
        phone.attach(vec![Picked {
            no_location: true,
            ..picked
        }]);
        // On its way before it goes, or it may be the next upload, or not.
        assert_eq!(phone.upload().1, "b.jpg");
        let other = phone.chat().files.remove(1);
        assert_eq!(other.photo.unwrap().original_is, "0.1 MB · has no location");
        phone.core.detach(other.id);

        // Nothing of the copies stays in the cache.
        let left = std::fs::read_dir(&phone.core.dir).unwrap().flatten();
        let left: Vec<_> = left.map(|f| f.file_name()).collect();
        assert!(
            !left
                .iter()
                .any(|f| f.to_string_lossy().starts_with("cache ")),
            "{left:?}"
        );

        // The original is every byte of it, and takes the place of the other.
        phone.core.pick_size(photo().id, true);
        phone.core.send();
        let (id, name, bytes) = phone.upload();
        assert_eq!((&*name, bytes), ("a.heic", vec![b'o'; 6_200_000]));
        assert_eq!(phone.chat().files.len(), 1);
        // Back to the smaller one while that is on its way.
        phone.core.pick_size(photo().id, false);
        phone.uploaded(id, "large");
        let (id, name, _) = phone.upload();
        assert_eq!(name, "a.jpg");
        assert_eq!(phone.sent(), []);
        phone.uploaded(id, "small again");
        assert_eq!(phone.sent(), [with_files("", &["small again"])]);
    }

    #[test]
    fn what_cannot_go_is_refused_at_once() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        let big = Picked {
            path: String::new(),
            ..phone.picked("clip.mp4", 1, false)
        };
        phone.attach(vec![Picked {
            size: 34_000_000,
            ..big.clone()
        }]);
        assert_eq!(
            phone.chat().error,
            "“clip.mp4” is 34.0 MB. A file can be at most 10 MB."
        );
        phone.attach(vec![phone.picked("clip.mp4", 11 << 20, false)]);
        assert!(phone.chat().error.contains("11.5 MB"));
        assert!(phone.chat().files.is_empty());
        // Of a large photo only the smaller one goes.
        phone.attach(vec![phone.picked("pano.jpg", 11 << 20, true)]);
        let pano = phone.chat().files.remove(0);
        assert_eq!(pano.photo.unwrap().original_is, "");
        core.pick_size(pano.id.clone(), true);
        assert!(!phone.chat().files[0].photo.as_ref().unwrap().original);
        core.detach(pano.id);
        let store = attach::store(&core.dir, &lock(&core.inner).computer);
        assert!(phone.chat().files.is_empty() && attach::load(&store).is_empty());

        let many = (0..11).map(|i| phone.picked(&format!("{i}"), 1, false));
        phone.attach(many.collect());
        assert_eq!(phone.chat().files.len(), 10);
        assert_eq!(phone.chat().error, "A message takes at most 10 files.");
        // The computer is forgotten, with all that waits for it.
        let id = lock(&core.inner).computer.clone();
        core.forget(id);
        assert!(!store.exists());
    }

    #[test]
    fn dictated_words_go_to_the_chat_they_were_spoken_in() {
        let phone = Phone::new(vec![text(to("a"), "look at")]);
        let core = &phone.core;
        let dictate = |send| {
            core.open("a".into());
            phone.asked();
            let words = core.dictate(vec![0; 4], Polish::Verbatim, String::new(), send);
            let server = async {
                let (id, _) = phone.requests.recv().await.unwrap();
                core.open("b".into());
                let heard = Response::Text(" the log ".into());
                phone.hear(NetMsg::Response(id, Ok(heard)));
            };
            smol::block_on(smol::future::zip(words, server)).0.unwrap();
            assert_eq!(core.text(), "");
            let sent = |r: &Request| matches!(r, Request::SendPrompt { .. });
            phone.asked().0.into_iter().find(sent)
        };
        // Behind a text they wait for a look, alone they go.
        assert_eq!(dictate(true), None);
        core.open("a".into());
        assert_eq!(core.text(), "look at the log");
        core.typed(String::new());
        let prompt = Request::SendPrompt {
            thread_id: tid("a"),
            text: "the log".into(),
        };
        assert_eq!(dictate(true), Some(prompt));
        assert_eq!(dictate(false), None);
    }

    #[test]
    fn a_long_recording_is_cut_where_it_is_quiet() {
        const SECOND: usize = 16_000;
        let short = vec![900; 60 * SECOND];
        assert_eq!(clips(&short), [&short[..]]);
        // 150 seconds of speech with pauses at 55 and at 108 seconds.
        let mut long = vec![900; 150 * SECOND];
        for pause in [55, 108] {
            long[pause * SECOND..(pause + 1) * SECOND].fill(3);
        }
        let cut = clips(&long);
        assert_eq!(cut.concat(), long);
        let ends = [cut[0].len(), cut[0].len() + cut[1].len()];
        assert_eq!(ends.map(|e| e / SECOND), [55, 108]);
        assert_eq!(cut.len(), 3);
    }

    #[test]
    fn speech_stands_out_from_a_quiet_room() {
        let of = |peak: i16| loudness([0, peak, -peak].map(i16::to_le_bytes).concat());
        assert_eq!([of(0), loudness(vec![])], [0., 0.]);
        assert!(of(100) < 0.05 && of(i16::MAX) > 0.99);
        assert!((0.5..0.8).contains(&of(3000)), "{}", of(3000));
    }

    #[test]
    fn words_spoken_without_a_connection_wait_for_one() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        phone.asked();
        phone.hear(gone());
        let words = core.dictate(vec![0; 4], Polish::Verbatim, String::new(), false);
        // The recording runs on this thread alone.
        let here = std::thread::current().id();
        let drawn = || {
            let all = phone.told.3.lock().unwrap();
            all.iter().filter(|by| **by == here).count()
        };
        let before = drawn();
        let server = async {
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(phone.asked().0.is_empty());
            // It waits quietly: nothing is tried or drawn again until there is a connection.
            assert_eq!(drawn(), before);
            phone.hear(NetMsg::Online(None, vec![]));
            let id = loop {
                let (id, req) = phone.requests.recv().await.unwrap();
                if matches!(req, Request::Transcribe { .. }) {
                    break id;
                }
            };
            phone.hear(NetMsg::Response(id, Ok(Response::Text("hello".into()))));
        };
        smol::block_on(smol::future::zip(words, server)).0.unwrap();
        assert_eq!(core.text(), "hello");
    }

    #[test]
    fn what_was_said_waits_for_the_speech_model() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        phone.asked();
        let error = |code, why: &str| {
            let message = why.to_owned();
            Err(ProtoError { code, message })
        };
        // How long the next clip is that comes in, and what is held after this answer to it.
        let clip = async |answer| {
            let (id, pcm) = loop {
                let (id, req) = phone.requests.recv().await.unwrap();
                if let Request::Transcribe { pcm } = req {
                    break (id, pcm);
                }
            };
            phone.hear(NetMsg::Response(id, answer));
            smol::future::yield_now().await;
            (pcm.len(), phone.chat().hold)
        };
        let say = || core.dictate(vec![1; 4000], Polish::Verbatim, String::new(), false);
        let text = |text: &str| Ok(Response::Text(text.into()));
        let server = async {
            let loading = error(ErrorCode::Downloading, "wait");
            assert_eq!(clip(loading).await, (2000, Some(Hold::Download)));
            let why = "no memory".to_owned();
            let broken = error(ErrorCode::BadRequest, &why);
            assert_eq!(clip(broken).await, (1600, Some(Hold::Failed { why })));
            assert_eq!(clip(text("")).await.0, 1600);
            assert_eq!(clip(text("hello")).await.0, 2000);
        };
        smol::block_on(smol::future::zip(say(), server)).0.unwrap();
        assert_eq!((core.text().as_str(), phone.chat().hold), ("hello", None));

        // Thrown away while it is held.
        let thrown = async {
            let loading = error(ErrorCode::Downloading, "wait");
            assert_eq!(clip(loading).await.1, Some(Hold::Download));
            Ok(())
        };
        smol::block_on(smol::future::or(say(), thrown)).unwrap();
        assert_eq!((core.text().as_str(), phone.chat().hold), ("hello", None));
    }

    #[test]
    fn earlier_messages_are_asked_for_once() {
        let phone = Phone::new(vec![]);
        let page = |ids: std::ops::Range<i64>, more| {
            let messages = ids.map(|id| msg(id, Role::User, &id.to_string()));
            let timeline = Timeline {
                messages: messages.collect(),
                ..Default::default()
            };
            Ok(Response::TimelinePage {
                timeline,
                more,
                users_before: if more { 2 } else { 0 },
            })
        };
        let get = |before| Request::GetTimelinePage {
            thread_id: tid("a"),
            before,
            limit: PAGE,
        };
        phone.core.open("a".into());
        let (asked, id) = phone.asked();
        assert!(asked.ends_with(&[get(None)]));
        phone.hear(NetMsg::Response(id, page(3..5, true)));
        let before = phone.chat();
        assert_eq!(before.first, Some(3));
        phone.core.earlier();
        phone.core.earlier();
        let (asked, id) = phone.asked();
        assert_eq!(asked, [get(Some(3))]);
        phone.hear(NetMsg::Response(id, page(1..3, false)));
        assert_eq!(phone.items(), ["1", "2", "3", "4"].map(user));

        // What was there keeps its key, whatever comes in before or after it. So does a reply
        // when it is complete.
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::TextDelta {
            thread_id: tid("a"),
            message_id: "m".into(),
            text: "One.\n\nTwo.".into(),
        }));
        let chat = phone.chat();
        assert_eq!(chat.first, None);
        assert_eq!(chat.items[2..4], before.items);
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id: tid("a"),
            role: Role::Assistant,
            text: "One.\n\nTwo.".into(),
            message_id: Some("m".into()),
        }));
        assert_eq!(chat.items.len(), 6);
        // Only now can its code be run.
        let mut done = chat.items;
        for shown in &mut done {
            if let Item::Assistant { live, .. } = &mut shown.item {
                assert!(std::mem::take(live));
            }
        }
        assert_eq!(phone.chat().items, done);
    }

    #[test]
    fn a_rewind_on_the_computer_shows_here() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.asked();
        let tell = |e| phone.hear(NetMsg::Event(e));
        for text in ["one", "two"] {
            tell(Event::MessageAppended {
                thread_id: tid("a"),
                role: Role::User,
                text: text.into(),
                message_id: None,
            });
        }
        let undone = || phone.chat().items.into_iter().map(|i| i.undone);
        assert!(undone().eq([false, false]));
        tell(Event::ThreadRewound {
            thread_id: tid("a"),
            turn_id: bunshn_protocol::TurnId("x".into()),
        });
        let (id, req) = phone.requests.try_recv().unwrap();
        let thread_id = tid("a");
        assert_eq!(req, Request::GetTurns { thread_id });
        let turns = [false, true].map(|reverted| log::tests::turn(Some(true), reverted));
        phone.hear(NetMsg::Response(id, Ok(Response::Turns(turns.to_vec()))));
        assert!(undone().eq([false, true]));
    }

    #[test]
    fn what_a_turn_did_can_be_looked_into() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.hear(turns("a", ThreadStatus::Working));
        phone.asked();
        let tell = |e| phone.hear(NetMsg::Event(e));
        let say = |role, text: &str| {
            tell(Event::MessageAppended {
                thread_id: tid("a"),
                role,
                text: text.into(),
                message_id: None,
            });
        };
        let think = |text: &str| {
            phone.hear(NetMsg::Ephemeral(EphemeralEvent::ReasoningDelta {
                thread_id: tid("a"),
                message_id: "m".into(),
                text: text.into(),
            }));
        };
        say(Role::User, "one");
        think("Let me ");
        think("look");
        // The line above the message box says that it goes on.
        assert_eq!(phone.items(), [user("one")]);
        tell(Event::ToolCallStarted {
            thread_id: tid("a"),
            call_id: "c".into(),
            name: "Bash".into(),
            input_summary: "ls".into(),
            input_json: r#"{"command":"ls"}"#.into(),
        });
        tell(Event::ToolCallFinished {
            thread_id: tid("a"),
            call_id: "c".into(),
            ok: true,
            output_excerpt: "a.rs".into(),
        });
        say(Role::Assistant, "Done");
        // The turn that changed files, once the server has compared them.
        let turn = bunshn_protocol::TurnInfo {
            finished_at: Some(1),
            has_checkpoint: true,
            files_changed: 2,
            additions: 5,
            deletions: 1,
            ..log::tests::turn(Some(true), false)
        };
        phone.asked();
        tell(Event::TurnCheckpointed {
            thread_id: tid("a"),
            turn: turn.clone(),
        });
        let (id, req) = phone.requests.try_recv().unwrap();
        let thread_id = tid("a");
        assert_eq!(req, Request::GetTurns { thread_id });
        phone.hear(NetMsg::Response(id, Ok(Response::Turns(vec![turn]))));
        say(Role::User, "two");

        let items = phone.items();
        let thought = "Let me look";
        assert!(matches!(&items[3], Item::Step { text, .. } if text == thought));
        let changed = Item::Changed {
            turn_id: "x".into(),
            title: "Turn 1".into(),
            files: 2,
            additions: 5,
            deletions: 1,
        };
        assert_eq!(items[6..], [changed, user("two")]);
        assert_eq!(phone.chat().changes, 1);
        // The answers alone, a way to the reasoning and the steps, and the files.
        let brief = phone.core.chat(Detail::Minimal).unwrap().items;
        let keys: Vec<_> = brief.iter().map(|i| &*i.key).collect();
        assert_eq!(keys, ["0", "turn 1", "3", "changed x", "4"]);

        let step = phone.core.step("c".into()).unwrap();
        assert_eq!(
            (&*step.input[0].text, &*step.output[0].text),
            ("$ ls", "a.rs")
        );
        assert_eq!(phone.core.step("d".into()), None);

        // The files of the turn.
        let ask = |scope: crate::git::Scope| {
            let answer = phone.core.changes(scope);
            let serve = async {
                let (id, req) = phone.requests.recv().await.unwrap();
                phone.hear(NetMsg::Response(id, Ok(Response::Diff(vec![]))));
                req
            };
            let (files, req) = smol::block_on(smol::future::zip(answer, serve));
            assert_eq!(files.unwrap(), []);
            req
        };
        let diff = |scope| Request::GetDiff {
            thread_id: tid("a"),
            scope,
        };
        let turn = crate::git::Scope::Turn { id: "x".into() };
        assert_eq!(ask(turn), diff(DiffScope::Turn(TurnId("x".into()))));
        assert_eq!(ask(crate::git::Scope::Thread), diff(DiffScope::Thread));
    }

    #[test]
    fn new_opens_an_empty_thread_also_where_there_is_only_one_main_thread() {
        let phone = Phone::new(vec![]);
        phone.core.new_thread(None);
        assert!(phone.chat().setup.is_some());
        let mut one = project("p", "Shop");
        (one.single_thread, one.default_thread_id) = (true, tid("a"));
        phone.hear(NetMsg::Event(Event::ProjectUpdated(one)));
        phone.core.new_thread(Some("p".into()));
        let chat = phone.chat();
        assert_eq!(chat.thread_id, "");
        assert!(chat.setup.is_some());
    }

    #[test]
    fn another_new_thread_is_spoken_once_the_last_one_is_there() {
        let phone = Phone::new(vec![]);
        phone.core.new_thread(None);
        assert!(!phone.core.still_starting());
        phone.core.typed("The first one".into());
        phone.asked();
        phone.core.send();
        let (_, id) = phone.asked();
        assert!(phone.core.still_starting());
        let made = Response::Thread(thread("n", "p", 9));
        phone.hear(NetMsg::Response(id, Ok(made)));
        assert!(!phone.core.still_starting());
    }

    #[test]
    fn folders_and_projects_are_added_from_here() {
        use smol::future::zip;
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        phone.asked();
        let answer = |r| {
            let (mut asked, id) = phone.asked();
            phone.hear(NetMsg::Response(id, r));
            asked.pop().unwrap()
        };
        let set = |folders: &[&str]| Request::SetProjectFolders {
            project_id: ProjectId("p".into()),
            folders: folders.iter().map(|f| f.to_string()).collect(),
        };
        let mut two = project("p", "Shop");
        two.folders = vec!["/web".into(), "/app".into()];
        phone.hear(NetMsg::Event(Event::ProjectUpdated(two)));
        let id = || "p".to_owned();
        smol::block_on(async {
            let add = core.add_folder(id(), "/docs".into());
            let (done, req) = zip(add, async { answer(Ok(Response::Ok)) }).await;
            done.unwrap();
            assert_eq!(req, set(&["/web", "/app", "/docs"]));
            let gone = core.remove_folder(id(), "/web".into());
            let why = || ProtoError {
                code: ErrorCode::BadRequest,
                message: "no".into(),
            };
            let (done, req) = zip(gone, async { answer(Err(why())) }).await;
            assert_eq!(done.unwrap_err().to_string(), "no");
            assert_eq!(req, set(&["/app"]));

            // A folder that is gone: the look starts at home.
            let list = bunshn_protocol::FolderList {
                path: "/home/me".into(),
                parent: Some("/home".into()),
                folders: vec![],
                places: vec![],
            };
            let answers = async {
                let first = answer(Err(why()));
                smol::future::yield_now().await;
                (first, answer(Ok(Response::Folders(list))))
            };
            let (look, asked) = zip(core.look(None, Some(id())), answers).await;
            assert_eq!(look.unwrap().here.name, "me");
            let browse = |path: Option<&str>| Request::BrowseFolders {
                path: path.map(str::to_owned),
            };
            assert_eq!(asked, (browse(Some("/Shop/..")), browse(None)));

            // From the list, a new thread opens in the new project; one that is written moves.
            for name in ["One", "Two"] {
                let made = Ok(Response::Project(project(name, name)));
                let add = core.add_project(format!("/{name}"));
                let (done, _) = zip(add, async { answer(made) }).await;
                done.unwrap();
                assert_eq!(phone.chat().project, name);
                core.typed("Fix it".into());
                phone.asked();
            }
            assert_eq!(core.text(), "Fix it");
            let left = lock(&core.inner)
                .state
                .typed(&MessageTo::New(ProjectId("One".into())));
            assert_eq!(left.text, "");
        });
    }

    #[test]
    fn the_first_start_says_which_agents_are_ready() {
        use bunshn_protocol::{AccountLimits, HarnessInfo, LimitState};
        let phone = Phone::start(folder());
        let core = &phone.core;
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(snapshot), vec![]));
        assert_eq!(core.first_start(), "");
        let (asked, id) = phone.asked();
        assert_eq!(asked, [Request::ListHarnesses]);
        let has = |provider| HarnessInfo {
            provider,
            path: "x".into(),
            version: Some("1".into()),
        };
        let both = vec![has(Provider::ClaudeCode), has(Provider::Codex)];
        phone.hear(NetMsg::Response(id, Ok(Response::Harnesses(both))));
        assert_eq!(core.first_start(), "");
        let (asked, id) = phone.asked();
        assert_eq!(asked.len(), 2);
        let plan = |provider, state| {
            Ok(Response::PlanLimits(AccountLimits {
                provider,
                plan: None,
                state,
                read_at: 1,
                now: 1,
                account: None,
            }))
        };
        let out = LimitState::Unknown("Codex is not signed in.".into());
        phone.hear(NetMsg::Response(
            id - 1,
            plan(Provider::ClaudeCode, LimitState::None),
        ));
        phone.hear(NetMsg::Response(id, plan(Provider::Codex, out)));
        assert_eq!(
            core.first_start(),
            "Ready: Claude Code\nSign in on your computer: Codex"
        );
        // Signed in since: asked again when the chat comes into sight.
        core.first_start_again();
        let (asked, id) = phone.asked();
        let again = Request::PlanLimits {
            provider: Provider::Codex,
            again: true,
            start: true,
        };
        assert_eq!(asked, [again, Request::ListHarnesses]);
        let now_in = plan(Provider::Codex, LimitState::None);
        phone.hear(NetMsg::Response(id - 1, now_in));
        assert_eq!(core.first_start(), "Ready: Claude Code, Codex");
    }

    #[test]
    fn the_computer_says_what_there_is_to_choose() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        let answer = |id, r| phone.hear(NetMsg::Response(id, r));
        let agent = || phone.chat().setup.unwrap().agent;
        core.new_thread(None);
        let provider = Provider::ClaudeCode;
        let default = Request::HarnessDefault { provider };
        let (asked, id) = phone.asked();
        assert_eq!(asked, std::slice::from_ref(&default));
        let model = |id: &str, name: &str| bunshn_protocol::ModelInfo {
            id: id.into(),
            name: name.into(),
        };
        let runs = Response::DefaultModel {
            model: Some(model("opus", "Opus 5.5")),
            effort: Some("high".into()),
        };
        answer(id, Ok(runs));
        assert_eq!(agent(), "Claude Code · Opus 5.5 · High");

        core.ask_picks(Part::Harness);
        core.ask_picks(Part::Harness);
        let (asked, id) = phone.asked();
        let models = Request::ListModels {
            thread_id: tid("a"),
        };
        assert_eq!(asked, [Request::ListHarnesses, models]);
        let has = bunshn_protocol::HarnessInfo {
            provider,
            path: "claude".into(),
            version: Some("2".into()),
        };
        answer(id - 1, Ok(Response::Harnesses(vec![has])));
        let missing = |p: Pick| p.missing;
        let harnesses = core.picks(Part::Harness, "".into()).into_iter();
        let harnesses = harnesses.map(missing);
        assert!(harnesses.eq([false, true, true, true, true]));
        // A list that does not come is no error to show: there is the built-in one.
        let (code, message) = (ErrorCode::Internal, "broken".to_owned());
        answer(id, Err(ProtoError { code, message }));
        assert_eq!(phone.chat().error, "");
        let models = core.picks(Part::Model, "".into());
        assert_eq!(models[0].name, "Default (Opus 5.5 · High)");
        assert!(models.len() > 1 && models[0].on);

        // After a break it may have changed.
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(phone.asked().0, [default]);
        assert_eq!(agent(), "Claude Code · Default");
    }

    #[test]
    fn the_agent_of_a_thread_is_changed_on_the_computer() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        let mut a = thread("a", "p", 3);
        a.model = Some("opus".into());
        phone.hear(NetMsg::Event(Event::ThreadUpdated(a)));
        core.open("a".into());
        let thread_id = tid("a");
        let list = Request::ListModels {
            thread_id: thread_id.clone(),
        };
        let mut asked = std::iter::from_fn(|| phone.requests.try_recv().ok());
        let (id, _) = asked.find(|(_, r)| *r == list).unwrap();
        phone.asked();
        let opus = bunshn_protocol::ModelInfo {
            id: "opus".into(),
            name: "Opus 5.5".into(),
        };
        let models = Response::Models {
            models: vec![opus],
            current: None,
        };
        phone.hear(NetMsg::Response(id, Ok(models)));
        let runs = phone.chat().runs.unwrap();
        assert_eq!((&*runs.harness, &*runs.model), ("claude", "Opus 5.5"));

        // A look at another harness is not a change yet.
        core.ask_picks(Part::Harness);
        core.pick(Part::Harness, "codex".into());
        let changes = |r: &Request| matches!(r, Request::SetThreadProvider { .. });
        assert!(!phone.asked().0.iter().any(changes));
        let first = core.picks(Part::Model, "".into()).remove(0).id;
        core.pick(Part::Model, first.clone());
        let codex = Request::SetThreadProvider {
            thread_id,
            provider: Provider::Codex,
            model: None,
        };
        assert_eq!(phone.asked().0, [codex]);
        phone.hear(gone());
        core.pick(Part::Model, first);
        assert!(phone.asked().0.is_empty());
    }

    /// The phone with the chat of "a" open, and its sub-thread "kid", which waits for the user.
    fn waiting(events: Vec<Event>) -> Phone {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let mut kid = thread("kid", "p", 3);
        kid.parent_id = Some(tid("a"));
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid.clone())));
        kid.status = ThreadStatus::NeedsYou;
        for e in events.into_iter().chain([Event::ThreadUpdated(kid)]) {
            phone.hear(NetMsg::Event(e));
        }
        phone.asked();
        phone
    }

    fn wants(tool: &str, input: &str) -> Event {
        Event::ApprovalRequested {
            thread_id: tid("kid"),
            approval_id: ApprovalId("ap".into()),
            tool_name: tool.into(),
            input_summary: "".into(),
            input_json: input.into(),
            call_id: None,
        }
    }

    impl Phone {
        fn workers(&self) -> Vec<Worker> {
            let rows = |i| match i {
                Item::Workers { rows } => rows,
                _ => Vec::new(),
            };
            self.items().into_iter().flat_map(rows).collect()
        }

        fn card(&self) -> Worker {
            self.workers().remove(0)
        }

        fn ask(&self) -> Ask {
            self.card().ask.unwrap()
        }
    }

    #[test]
    fn a_key_goes_to_the_computer_alone() {
        let input = r#"{"name":"x","source":"npx x","keys":["API_KEY","OTHER"]}"#;
        let phone = waiting(vec![wants("bunshn__add_mcp_server", input)]);
        assert_eq!(phone.ask().keys, ["API_KEY", "OTHER"]);
        let typed = vec![" s3cret ".into(), " ".into()];
        phone.core.allow_with_keys("ap".into(), typed);
        let asked = phone.asked().0;
        let key = bunshn_protocol::Secret("s3cret".into());
        let with_key = Request::AllowWithKeys {
            approval_id: ApprovalId("ap".into()),
            keys: vec![("API_KEY".into(), key)],
        };
        assert_eq!(asked, [with_key]);
        assert!(!format!("{asked:?}").contains("s3cret"));
        assert_eq!(phone.card().ask, None);
    }

    #[test]
    fn a_threads_events_are_read_page_by_page() {
        use bunshn_protocol::{EventCursor, EventKind, EventResult, Events, ThreadEvent};
        let phone = Phone::new(vec![]);
        // A computer that does not say it can is not asked.
        assert_eq!(phone.core.observation("t".into()), None);
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::ShowsFigures));
        phone.asked();
        phone.core.read_figures("t".into());
        let (asked, last) = phone.asked();
        assert!(matches!(asked[0], Request::GetFigures { subs: true, .. }));
        assert!(matches!(asked[1], Request::GetEvents { .. }));
        let event = |id: &str, result| ThreadEvent {
            id: id.into(),
            thread_id: ThreadId("t".into()),
            kind: EventKind::Tool,
            at: 1,
            ms: None,
            name: "bunshn__show".into(),
            line: "plan.md".into(),
            result,
            turn: Some(1),
            call_id: None,
            message: None,
        };
        let page = |id: &str, result, next| {
            let events = vec![event(id, result)];
            Ok(Response::Events(Events {
                events,
                next,
                total: 2,
            }))
        };
        let next = Some(EventCursor {
            key: 1,
            id: "b".into(),
        });
        phone.hear(NetMsg::Response(last, page("b", EventResult::Failed, next)));
        let seen = phone.core.observation("t".into()).unwrap();
        assert!(seen.more);
        let first = &seen.events[0];
        assert_eq!((&*first.name, &*first.took), ("show", ""));
        assert_eq!((first.failed, &*first.result), (true, "Failed"));
        phone.core.earlier_events();
        let (_, last) = phone.asked();
        phone.hear(NetMsg::Response(last, page("a", EventResult::Done, None)));
        let seen = phone.core.observation("t".into()).unwrap();
        assert_eq!((seen.events.len(), seen.more), (2, false));
        // Another thread's page is not shown as this one's.
        assert!(
            phone
                .core
                .observation("u".into())
                .unwrap()
                .events
                .is_empty()
        );
    }

    #[test]
    fn skills_are_asked_for_and_kept_for_their_project() {
        let phone = Phone::new(vec![]);
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::ListsSkills));
        phone.asked();
        assert_eq!(phone.core.skills_page("p".into(), "".into()), None);
        let answered = smol::block_on(smol::future::zip(
            phone.core.ask_skills("p".into()),
            async {
                let (id, req) = phone.requests.recv().await.unwrap();
                let list = Response::Skills(crate::skills::tests::list(true));
                phone.hear(NetMsg::Response(id, Ok(list)));
                req
            },
        ));
        let wanted = Request::ListSkills {
            project_id: ProjectId("p".into()),
            again: false,
        };
        assert_eq!(answered.1, wanted);
        assert!(answered.0.unwrap(), "Grok has yet to answer");
        let page = phone.core.skills_page("p".into(), "".into()).unwrap();
        assert_eq!(page.groups[0].title, "In Shop");
        assert_eq!(phone.core.skills_page("q".into(), "".into()), None);
    }

    /// What the card offers goes to the computer, but not to one that keeps no list; and the list
    /// is asked for again when it is another one.
    #[test]
    fn what_is_always_allowed_says_for_what() {
        let phone = Phone::new(vec![]);
        let card = r#"{"command":"make","newer_apps_offer":"this thread, this project"}"#;
        let ask = bunshn_protocol::Approval {
            approval_id: ApprovalId("a".into()),
            thread_id: tid("t"),
            tool_name: "Bash".into(),
            input_summary: "make".into(),
            input_json: card.into(),
            questions: vec![],
            call_id: None,
        };
        let lasts = || lock(&phone.core.inner).state.ask(&ask).lasts;
        assert!(lasts().is_empty());
        let list = || smol::block_on(phone.core.ask_allowed());
        assert!(list().is_err());
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::AllowedChanged));
        let answers: Vec<_> = lasts().into_iter().map(|l| l.answer).collect();
        assert_eq!(answers, [Answer::InThread, Answer::InProject]);
        phone.asked();
        let line = bunshn_protocol::AllowedLine {
            id: 7,
            scope: AllowScope::Everywhere,
            thread_id: None,
            project_id: None,
            kind: "command".into(),
            text: "ls".into(),
            folder: Some("/shop".into()),
            by: "Codex, shell".into(),
            added_at: 0,
        };
        let (got, wanted) = smol::block_on(smol::future::zip(phone.core.ask_allowed(), async {
            let (id, req) = phone.requests.recv().await.unwrap();
            phone.hear(NetMsg::Response(id, Ok(Response::Allowed(vec![line]))));
            req
        }));
        got.unwrap();
        assert_eq!(wanted, Request::ListAllowed);
        let page = phone.core.allowed_page().unwrap();
        assert_eq!(
            (page[0].title.as_str(), page[0].rows[0].id),
            ("Everywhere", 7)
        );
        let why = "gone".into();
        phone.hear(NetMsg::Offline(Link::Offline { why }));
        assert!(lasts().is_empty() && phone.core.allowed_page().is_none());
    }

    /// An older server ends the connection on a request it does not know.
    #[test]
    fn skills_are_not_asked_of_a_server_that_did_not_announce_them() {
        let phone = Phone::new(vec![]);
        phone.asked();
        let refused = || smol::block_on(phone.core.ask_skills("p".into())).is_err();
        assert!(refused());
        assert!(phone.asked().0.is_empty());
        // What one connection announced says nothing of the next.
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::ListsSkills));
        let why = "gone".into();
        phone.hear(NetMsg::Offline(Link::Offline { why }));
        phone.hear(NetMsg::Online(None, vec![]));
        phone.asked();
        assert!(refused());
        assert!(phone.asked().0.is_empty());
    }

    #[test]
    fn a_card_moves_to_the_turn_its_sub_thread_is_on() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let mut kid = thread("kid", "p", 3);
        (kid.parent_id, kid.created_at) = (Some(tid("a")), 15);
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid)));
        let asked = |thread: &str| {
            let mut found = None;
            while let Ok((id, req)) = phone.requests.try_recv() {
                let its = matches!(&req, Request::GetTurns { thread_id } if thread_id.0 == thread);
                if its {
                    found = Some(id);
                }
            }
            found.unwrap()
        };
        let turns_of_kid = asked("kid");
        // The parent's page: the card is where the sub-thread was started.
        let page = |thread: &str, ids: [i64; 3]| {
            let mut messages = ids.map(|id| msg(id, Role::User, &id.to_string()));
            for m in &mut messages {
                (m.created_at, m.thread_id) = (m.id * 10, tid(thread));
            }
            let timeline = Timeline {
                messages: messages.to_vec(),
                ..Default::default()
            };
            Response::TimelinePage {
                timeline,
                more: false,
                users_before: 0,
            }
        };
        {
            let mut me = lock(&phone.core.inner);
            let Response::TimelinePage { timeline, .. } = page("a", [1, 2, 3]) else {
                unreachable!()
            };
            me.state
                .on_log(&tid("a"), |log, at| log.load(timeline, false, 0, at));
        }
        let rows = || -> Vec<String> {
            let item = |s: crate::chat::Shown| match s.item {
                Item::User { text, .. } => format!("{text}@{}", s.key),
                Item::Workers { .. } => "card".into(),
                _ => "?".into(),
            };
            phone.chat().items.into_iter().map(item).collect()
        };
        assert_eq!(rows(), ["1@0", "card", "2@1", "3@2"]);
        // Its turns say that the latest began after the second message.
        let turn = |started_at, finished_at| bunshn_protocol::TurnInfo {
            thread_id: tid("kid"),
            started_at,
            finished_at,
            ..log::tests::turn(finished_at.map(|_| true), false)
        };
        let two = vec![turn(15, Some(16)), turn(25, Some(26))];
        phone.hear(NetMsg::Response(turns_of_kid, Ok(Response::Turns(two))));
        assert_eq!(rows(), ["1@0", "2@1", "card", "3@2"]);
        // A third begins: the card goes to the end at once, and the other rows keep their keys.
        phone.hear(NetMsg::Event(Event::TurnStarted {
            thread_id: tid("kid"),
            turn_id: bunshn_protocol::TurnId("y".into()),
        }));
        assert_eq!(rows(), ["1@0", "2@1", "3@2", "card"]);
        asked("kid");
    }

    #[test]
    fn text_typed_without_a_connection_outlives_the_app() {
        // As it is on the disk, while the app has the folder.
        let list = |phone: &Phone| -> Vec<Text> {
            let list = phone.core.dir.join(bunshn_protocol::UNSENT_HERE);
            let list = std::fs::read(list.join("list.json")).unwrap_or_default();
            type Lists = (Vec<(String, Unsent, Unsent)>, Vec<()>);
            let (texts, _): Lists = serde_json::from_slice(&list).unwrap_or_default();
            let text = |(env, now, had)| Text { env, now, had };
            texts.into_iter().map(text).collect()
        };
        let phone = Phone::new(vec![text(to("a"), "half")]);
        phone.keeps();
        phone.core.open("a".into());
        phone.core.typed("half a".into());
        phone.core.save();
        assert_eq!(list(&phone), [], "a computer that answers has it");
        let theirs = text(to("a"), "half a");
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(
            theirs.clone(),
        )));
        phone.hear(gone());
        phone.core.typed("half a day".into());
        phone.core.save();
        assert_eq!(list(&phone)[0].now, text(to("a"), "half a day"));

        // The next start, with the same folder: nothing writes there any more.
        kept::settled(&phone.core);
        lock(&phone.core.inner).store = None;
        let next = Phone::new(vec![]);
        let _ = std::fs::remove_dir_all(&next.core.dir);
        std::fs::rename(&phone.core.dir, &next.core.dir).unwrap();
        next.keeps();
        {
            let mut me = lock(&next.core.inner);
            me.state = State::default();
            me.take_here();
            // What another computer is to have waits for that one.
            let mut other = me.here.0.texts[0].clone();
            other.env = "bb".repeat(32);
            me.computers.put(pairing("bb", "t"));
            me.here.0.texts.push(other);
        }
        next.asked();
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![thread("a", "p", 2)],
            ..Default::default()
        };
        next.hear(NetMsg::Online(Some(snapshot), vec![theirs]));
        next.core.open("a".into());
        assert_eq!(next.core.text(), "half a day");
        let now = text(to("a"), "half a day");
        assert!(next.asked().0.contains(&Request::SetUnsent(now.clone())));
        assert_eq!(
            list(&next).len(),
            2,
            "the computer has not said that it has it"
        );
        next.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(now)));
        let left: Vec<_> = list(&next).into_iter().map(|t| t.env).collect();
        assert_eq!(left, ["bb".repeat(32)]);
        // Forgotten, it gets nothing any more.
        next.core.forget("bb".repeat(32));
        assert_eq!(list(&next), []);
        lock(&next.core.inner).store = None;
    }

    #[test]
    fn texts_of_a_test_build_are_taken_over_once() {
        let phone = Phone::new(vec![]);
        phone.keeps();
        let mut me = lock(&phone.core.inner);
        let dir = &phone.core.dir;
        me.computers.put(pairing("aa", "t"));
        me.computers.put(pairing("bb", "t"));
        let file = |computer: &str| {
            let store = attach::store(dir, &computer.repeat(32));
            std::fs::create_dir_all(&store).unwrap();
            store.join("texts.json")
        };
        let json = |u: &[Unsent]| serde_json::to_string(u).unwrap();
        let draft = text(to("a"), "half a day");
        std::fs::write(file("aa"), json(std::slice::from_ref(&draft))).unwrap();
        // One entry of the other is not a text; the rest of it still counts.
        let other = text(to("b"), "for the other");
        let damaged = json(std::slice::from_ref(&other)).replacen('[', "[7,", 1);
        std::fs::write(file("bb"), damaged).unwrap();
        // Something of the same box is here already.
        let newer = Text {
            env: "bb".repeat(32),
            now: text(to("b"), "newer"),
            had: Unsent::nothing(to("b")),
        };
        me.here.0.texts.push(newer);
        // A photo that waits is not touched.
        let photo = attach::store(dir, &"aa".repeat(32)).join("5");
        std::fs::create_dir_all(&photo).unwrap();

        // While the list cannot be written, the files stay for the next start.
        let blocked = dir.join(bunshn_protocol::UNSENT_HERE).join("list.json.tmp");
        std::fs::create_dir_all(&blocked).unwrap();
        assert!(me.take_old_texts(dir).is_some_and(|e| e.contains("lost")));
        assert!(file("aa").exists() && file("bb").exists());
        std::fs::remove_dir(&blocked).unwrap();
        assert!(me.take_old_texts(dir).is_some());
        assert!(!file("aa").exists() && !file("bb").exists() && photo.exists());
        assert_eq!(me.take_old_texts(dir), None);

        // They are on the disk as what no computer has, each once.
        me.store = None;
        let found = Store::open(dir).here.texts;
        let found: Vec<_> = found.iter().map(|t| (&t.env[..2], &*t.now.text)).collect();
        assert_eq!(
            found,
            [("bb", "for the other\nnewer"), ("aa", "half a day")]
        );

        // And the computer gets its own.
        me.take_here();
        drop(me);
        phone.asked();
        phone.hear(NetMsg::Online(None, vec![text(to("a"), "half")]));
        phone.core.open("a".into());
        assert_eq!(phone.core.text(), "half a day");
        assert!(phone.asked().0.contains(&Request::SetUnsent(draft)));

        // Cut off in the middle: nothing of it can be read, and it does not come up again.
        let mut me = lock(&phone.core.inner);
        me.store = Store::open(dir).store;
        std::fs::write(file("aa"), "[{\"to\":{\"Thr").unwrap();
        assert!(me.take_old_texts(dir).is_some_and(|e| e.contains("lost")));
        assert!(!file("aa").exists());
        assert_eq!(me.take_old_texts(dir), None);
    }

    #[test]
    fn a_sub_thread_asks_in_its_parents_chat() {
        let phone = waiting(vec![wants(
            "Bash",
            r#"{"command":"cd /Shop && cargo bench"}"#,
        )]);
        assert_eq!(phone.card().state, WorkerState::NeedsYou);
        let reach = ["a", "kid", "b"].map(|id| phone.core.reach(id.into()));
        assert_eq!(reach, [Reach::Here, Reach::Strip, Reach::Notify]);
        let ask = phone.ask();
        let lines: Vec<_> = ask.lines.iter().map(|l| &*l.text).collect();
        assert_eq!(lines, ["/Shop", "$ cd /Shop && cargo bench"]);
        // Without a connection an answer would be lost: nothing happens.
        phone.hear(gone());
        phone.core.answer("ap".into(), Answer::Always);
        assert_eq!(phone.ask(), ask);
        phone.hear(NetMsg::Online(None, vec![]));
        phone.asked();
        assert_eq!(phone.core.asking(), ["ap"]);
        assert!(!phone.core.holds_text());
        phone.core.answer("ap".into(), Answer::Always);
        // Its card is gone, and the answer is held until the server has it.
        assert!(phone.core.asking().is_empty());
        assert!(phone.core.holds_text());
        let always = Request::AnswerApproval {
            approval_id: ApprovalId("ap".into()),
            decision: ApprovalDecision::AllowAlways,
            message: None,
        };
        let (sent, id) = phone.asked();
        assert_eq!(sent, [always]);
        phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert!(!phone.core.holds_text());
        // It goes at once, so a second tap finds nothing to answer.
        assert_eq!(phone.card().ask, None);
        phone.core.answer("ap".into(), Answer::Always);
        assert!(phone.asked().0.is_empty());
    }

    #[test]
    fn an_agent_is_at_work_until_its_turn_ends() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        assert!(!phone.core.at_work());
        for (status, at_work) in [
            (ThreadStatus::Working, true),
            (ThreadStatus::NeedsYou, true),
            (ThreadStatus::Idle, false),
        ] {
            let mut t = thread("a", "p", 2);
            t.status = status;
            phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
            assert_eq!(phone.core.at_work(), at_work);
        }
    }

    #[test]
    fn a_typed_answer_takes_the_place_of_a_pick() {
        let question = |multi_select| bunshn_protocol::Question {
            header: "Size".into(),
            question: "Which size?".into(),
            options: vec![],
            multi_select,
            allow_other: true,
        };
        let phone = waiting(vec![
            wants("AskUserQuestion", "{}"),
            Event::QuestionAsked {
                thread_id: tid("kid"),
                approval_id: ApprovalId("ap".into()),
                questions: vec![question(false), question(true), question(false)],
            },
        ]);
        let ask = phone.ask();
        assert_eq!((&*ask.title, ask.lines.len()), ("", 0));
        assert_eq!(ask.questions.len(), 3);
        let picked = vec![vec!["1".into()], vec!["1".into()], vec!["1".into()]];
        let typed = [" 2 ", "2", " "].map(str::to_owned).to_vec();
        phone.core.reply("ap".into(), picked, typed);
        let answers = [&["2"][..], &["1", "2"], &["1"]];
        let answers = answers.map(|a| a.iter().map(|s| s.to_string()).collect());
        let answer = Request::AnswerQuestion {
            approval_id: ApprovalId("ap".into()),
            answers: answers.to_vec(),
        };
        assert_eq!(phone.asked().0, [answer]);
    }

    #[test]
    fn an_answer_that_is_begun_is_kept_and_shared() {
        let question = |multi_select| bunshn_protocol::Question {
            header: "Size".into(),
            question: "Which size?".into(),
            options: vec![],
            multi_select,
            allow_other: true,
        };
        let phone = waiting(vec![
            wants("AskUserQuestion", "{}"),
            Event::QuestionAsked {
                thread_id: tid("kid"),
                approval_id: ApprovalId("ap".into()),
                questions: vec![question(false), question(true)],
            },
        ]);
        let core = &phone.core;
        let to = MessageTo::Answer(tid("kid"), ApprovalId("ap".into()));
        let half = |picks: &[&str], typed: &str| HalfAnswer {
            picks: picks.iter().map(|p| (*p).to_owned()).collect(),
            typed: typed.into(),
        };
        let filled = |phone: &Phone| {
            let questions = phone.ask().questions.into_iter();
            let half = questions.map(|q| HalfAnswer {
                picks: q.picked,
                typed: q.typed,
            });
            half.collect::<Vec<_>>()
        };
        let before = phone.ask().filled;
        let here = [half(&["1"], ""), half(&["2", "3"], "or fo")];
        let (picked, typed) = here
            .iter()
            .map(|h| (h.picks.clone(), h.typed.clone()))
            .unzip();
        core.fill("ap".into(), picked, typed);
        core.save();
        let kept = unsent_answer(to.clone(), &here);
        assert_eq!(phone.asked().0, [Request::SetUnsent(kept.clone())]);
        assert_eq!(
            (filled(&phone), phone.ask().filled),
            (here.to_vec(), before)
        );
        // It is no new thread in the list.
        let rows = core.threads(false, false, false);
        assert!(!rows.iter().any(|r| matches!(r, ListItem::Unsent { .. })));
        // The computer goes on with it.
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(kept)));
        let there = [half(&["1"], ""), half(&["2"], "or four")];
        let theirs = unsent_answer(to.clone(), &there);
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(theirs)));
        assert_eq!(filled(&phone), there);
        assert!(phone.ask().filled > before);
        // Answered: nothing of it stays.
        phone.hear(NetMsg::Event(Event::ApprovalResolved {
            thread_id: tid("kid"),
            approval_id: ApprovalId("ap".into()),
            decision: ApprovalDecision::AllowOnce,
        }));
        assert!(!lock(&core.inner).state.unsent.contains_key(&to));
    }

    /// Its buttons do something else now, or are where the field was: no press is for them yet.
    #[test]
    fn what_another_device_fills_in_is_not_answered_unread() {
        let half = |id: &str, thread: &str, typed: &str| {
            let to = MessageTo::Answer(tid(thread), ApprovalId(id.into()));
            let half = HalfAnswer {
                picks: vec![],
                typed: typed.into(),
            };
            NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(unsent_answer(to, &[half])))
        };
        let answers = |phone: &Phone| {
            let asked = phone.asked().0.into_iter();
            let answer = |r: &Request| {
                matches!(
                    r,
                    Request::AnswerApproval { .. } | Request::AnswerQuestion { .. }
                )
            };
            asked.filter(answer).count()
        };
        // The words under a permission are cleared: "Allow once" is where the field was.
        let phone = waiting(vec![wants("Bash", r#"{"command":"ls"}"#)]);
        phone.hear(half("ap", "kid", "use git"));
        phone.rest();
        phone.hear(half("other", "kid", "x"));
        assert_eq!(phone.core.rest(), 0, "that card is not here");
        phone.hear(half("ap", "kid", ""));
        assert_eq!(phone.ask().instead, "");
        assert!(phone.core.rest() > 0);
        phone.core.answer("ap".into(), Answer::Once);
        assert_eq!(answers(&phone), 0);
        phone.rest();
        phone.core.answer("ap".into(), Answer::Once);
        assert_eq!(answers(&phone), 1);

        // A pick comes to a question.
        let question = bunshn_protocol::Question {
            header: "Size".into(),
            question: "Which size?".into(),
            options: vec![],
            multi_select: false,
            allow_other: true,
        };
        let phone = waiting(vec![
            wants("AskUserQuestion", "{}"),
            Event::QuestionAsked {
                thread_id: tid("kid"),
                approval_id: ApprovalId("ap".into()),
                questions: vec![question],
            },
        ]);
        let to = MessageTo::Answer(tid("kid"), ApprovalId("ap".into()));
        let large = HalfAnswer {
            picks: vec!["large".into()],
            typed: String::new(),
        };
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(
            unsent_answer(to, &[large]),
        )));
        let submit = || {
            let picked = phone.ask().questions[0].picked.clone();
            phone.core.reply("ap".into(), vec![picked], vec!["".into()]);
            answers(&phone)
        };
        assert_eq!(submit(), 0);
        phone.rest();
        assert_eq!(submit(), 1);

        // The same in the sheet, whose buttons look it.
        let phone = deep();
        phone.core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        phone.hear(half("1", "emu", "use the other"));
        phone.rest();
        assert!(phone.sheet().live);
        phone.hear(half("1", "emu", ""));
        phone.rests("1");
    }

    #[test]
    fn a_thread_is_read_when_the_user_looks_at_it() {
        let phone = Phone::new(vec![]);
        let finished = |phone: &Phone| {
            let t = Thread {
                unread_at: Some(5),
                ..thread("a", "p", 2)
            };
            phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
        };
        let read = |phone: &Phone| {
            let asked = phone.asked().0.into_iter();
            asked
                .filter(|r| matches!(r, Request::MarkRead { .. }))
                .count()
        };
        finished(&phone);
        assert_eq!(read(&phone), 0);
        phone.core.open("a".into());
        assert_eq!(read(&phone), 0, "it is not on the screen yet");
        phone.core.reading(true);
        assert_eq!(read(&phone), 1);
        // It finishes again, with the phone in a pocket: the connection stays, and so does "unread",
        // also when the app comes back to its settings.
        phone.core.reading(false);
        finished(&phone);
        phone.core.wake();
        assert_eq!(read(&phone), 0);
        phone.core.reading(true);
        assert_eq!(read(&phone), 1);
        // And in front of the user.
        finished(&phone);
        assert_eq!(read(&phone), 1);
    }

    #[test]
    fn what_to_do_instead_is_kept_with_the_card() {
        let phone = waiting(vec![wants("Bash", r#"{"command":"ls"}"#)]);
        let core = &phone.core;
        let to = MessageTo::Answer(tid("kid"), ApprovalId("ap".into()));
        let half = |typed: &str| {
            let half = HalfAnswer {
                picks: vec![],
                typed: typed.into(),
            };
            unsent_answer(to.clone(), &[half])
        };
        phone.asked();
        core.fill("ap".into(), vec![vec![]], vec!["use git ls-fi".into()]);
        core.save();
        assert_eq!(phone.asked().0, [Request::SetUnsent(half("use git ls-fi"))]);
        assert_eq!(phone.ask().instead, "use git ls-fi");
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(half(
            "use git ls-fi",
        ))));
        // The next start has it from the computer, as another phone does.
        let before = phone.ask().filled;
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(half(
            "use git ls-files",
        ))));
        assert_eq!(phone.ask().instead, "use git ls-files");
        assert!(phone.ask().filled > before);
        phone.rest();
        // A no that does not arrive gives the words to the message box, once.
        core.deny("ap".into(), "use git ls-files".into());
        phone.hear(gone());
        let state = &lock(&core.inner).state;
        assert_eq!(
            state.typed(&MessageTo::Thread(tid("kid"))).text,
            "use git ls-files"
        );
        assert!(state.typed(&to).is_empty());
    }

    #[test]
    fn back_from_a_sub_thread_is_its_parents_chat() {
        let phone = waiting(vec![wants("Bash", "{}")]);
        let core = &phone.core;
        phone.asked();
        core.open("kid".into());
        assert!(matches!(&phone.items()[..], [Item::Asks { .. }]));
        // Meanwhile the parent's chat goes on, and both are there without asking again.
        let thread_id = tid("a");
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id,
            role: Role::User,
            text: "go on".into(),
            message_id: None,
        }));
        core.leave();
        assert_eq!(phone.chat().thread_id, "a");
        assert_eq!(phone.items().last(), Some(&user("go on")));
        let runs = |id: &str| Request::GetRuns { thread_id: tid(id) };
        assert_eq!(phone.asked().0, [runs("kid"), runs("a")]);
        core.leave();
        assert_eq!(core.chat(Detail::ShowAll), None);
        // From the list, Back is the list.
        core.open("kid".into());
        core.leave();
        assert_eq!(core.chat(Detail::ShowAll), None);
    }

    #[test]
    fn a_diagram_that_came_while_its_chat_was_not_open_is_drawn() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        let mut kid = thread("kid", "p", 3);
        kid.parent_id = Some(tid("a"));
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid)));
        core.open("a".into());
        let say = |thread: &str, graph: &str| {
            phone.hear(NetMsg::Event(Event::MessageAppended {
                thread_id: tid(thread),
                role: Role::Assistant,
                text: format!("```mermaid\ngraph TD\n {graph}\n```"),
                message_id: None,
            }));
        };
        let drawn = || {
            let src = phone.items().into_iter().find_map(|i| match i {
                Item::Diagram { src } => Some(src),
                _ => None,
            });
            let src = src.expect("a diagram");
            (0..600).any(|_| {
                std::thread::sleep(Duration::from_millis(50));
                core.picture(src.clone()) != Picture::Pending
            })
        };
        say("kid", "K-->L");
        core.open("kid".into());
        assert!(drawn(), "on opening");
        say("a", "A-->B");
        core.leave();
        assert!(drawn(), "on going back");
    }

    /// A pairing at an address that never answers, so that a test is the only one to speak.
    fn silent(cert: &str, token: &str) -> Pairing {
        static SOCKET: std::sync::OnceLock<std::net::UdpSocket> = std::sync::OnceLock::new();
        let socket = SOCKET.get_or_init(|| std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
        Pairing {
            addr: socket.local_addr().unwrap().to_string(),
            ..pairing(cert, token)
        }
    }

    /// Two computers, "aa" in use, "bb" beside it.
    fn two() -> (Phone, [String; 2]) {
        let phone = Phone::new(vec![]);
        {
            let mut me = lock(&phone.core.inner);
            me.computers.put(silent("aa", "t"));
            me.computers.put(silent("bb", "t"));
        }
        (phone, ["aa", "bb"].map(|c| c.repeat(32)))
    }

    /// What is on disk: each computer's certificate, token and whether it is the one in use.
    fn saved(phone: &Phone) -> Vec<(String, String, bool)> {
        let all = Computers::load(&phone.core.dir);
        let row = |c: &computers::Computer| {
            let id = id_of(&c.pairing);
            let current = all.current.as_deref() == Some(&*id);
            (id[..2].to_owned(), c.pairing.token.0.clone(), current)
        };
        all.list.iter().map(row).collect()
    }

    fn row(cert: &str, token: &str, current: bool) -> (String, String, bool) {
        (cert.into(), token.into(), current)
    }

    #[test]
    fn a_switch_leaves_the_old_connection_behind() {
        let (phone, [a, b]) = two();
        let core = &phone.core;
        core.open("a".into());
        core.typed("for aa".into());
        let old = lock(&core.inner).conn;
        phone.asked();
        core.switch_to(b.clone());
        // What was typed goes to the computer left, and nothing of it stays.
        let typed = Request::SetUnsent(text(to("a"), "for aa"));
        assert!(phone.asked().0.contains(&typed));
        assert!(core.threads(false, false, false).is_empty());
        let current: Vec<_> = core.computers().into_iter().map(|c| c.current).collect();
        assert_eq!(current, [false, true]);

        // The old connection still talks: none of it shows, but its new token is kept.
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![thread("a", "p", 2)],
            ..Default::default()
        };
        phone.hear_of(old, &a, NetMsg::Online(Some(snapshot), vec![]));
        phone.hear_of(old, &a, gone());
        assert!(core.threads(false, false, false).is_empty());
        assert_eq!(core.link(), Link::Connecting);
        let rotated = silent("aa", "rotated");
        phone.hear_of(old, &a, NetMsg::Paired(rotated.clone()));
        let kept = [row("aa", "rotated", false), row("bb", "t", true)];
        assert_eq!(saved(&phone), kept);
        assert_eq!(lock(&core.inner).computer, b);

        // A forgotten computer does not come back that way.
        core.forget(a.clone());
        phone.hear_of(old, &a, NetMsg::Paired(rotated));
        assert_eq!(saved(&phone), [row("bb", "t", true)]);
    }

    #[test]
    fn a_late_token_does_not_replace_a_newer_one() {
        let (phone, [a, b]) = two();
        let core = &phone.core;
        let old = lock(&core.inner).conn;
        core.switch_to(b);
        core.switch_to(a.clone());
        phone.hear(NetMsg::Paired(silent("aa", "newer")));
        phone.hear_of(old, &a, NetMsg::Paired(silent("aa", "late")));
        assert_eq!(saved(&phone)[0], row("aa", "newer", true));
    }

    #[test]
    fn computers_are_renamed_and_forgotten() {
        let (phone, [a, b]) = two();
        let core = &phone.core;
        core.rename_computer(b.clone(), " Desk ".into());
        assert_eq!(core.computers()[1].name, "Desk");
        core.open("a".into());
        core.forget(a);
        assert_eq!(saved(&phone), [row("bb", "t", true)]);
        assert_eq!(lock(&core.inner).computer, b);
        assert!(core.threads(false, false, false).is_empty());
        core.forget(b);
        assert_eq!((core.link(), core.computers()), (Link::Unpaired, vec![]));
        assert!(saved(&phone).is_empty());
    }

    #[test]
    fn a_code_that_fails_keeps_the_computers() {
        let (phone, [a, _]) = two();
        let core = &phone.core;
        let (addr, cc) = (silent("cc", "").addr, "cc".repeat(32));
        let link = format!("bunshn://pair?addr={addr}&fp={cc}&token=pair-x");
        assert!(core.pair(link.clone()));
        assert!(core.trying());
        assert_eq!(core.computers().len(), 2);
        phone.hear(NetMsg::PairFailed(Link::Unknown));
        assert!(!core.trying() && !core.pair_error().is_empty());
        assert_eq!(lock(&core.inner).computer, a);
        assert_eq!(core.link(), Link::Connecting);

        // It works: the computer is added, and is the one in use.
        assert!(core.pair(link));
        phone.hear(NetMsg::Paired(silent("cc", "token")));
        assert!(!core.trying() && core.pair_error().is_empty());
        assert_eq!(saved(&phone)[2], row("cc", "token", true));
    }

    #[test]
    fn a_computer_that_is_new_to_the_phone_is_to_be_named() {
        let (phone, [a, _]) = two();
        let core = &phone.core;
        let new = || core.unnamed().map(|c| c.id);
        // Paired again: it has its name.
        assert!(core.pair(serde_json::to_string(&silent("aa", "again")).unwrap()));
        assert_eq!(new(), None);

        let [cc, dd] = ["cc", "dd"].map(|x| x.repeat(32));
        let addr = silent("cc", "").addr;
        assert!(core.pair(format!("bunshn://pair?addr={addr}&fp={cc}&token=pair-x")));
        // Not before the code has become a pairing.
        assert_eq!(new(), None);
        phone.hear(NetMsg::Paired(silent("cc", "token")));
        assert_eq!(new(), Some(cc.clone()));
        core.rename_computer(a, "Desk".into());
        assert_eq!(new(), Some(cc.clone()));
        core.rename_computer(cc, "Shed".into());
        assert_eq!(new(), None);

        // Kept as it is, or gone: it is not asked about.
        let again = serde_json::to_string(&silent("dd", "t")).unwrap();
        assert!(core.pair(again.clone()));
        core.keep_name();
        assert_eq!(new(), None);
        core.forget(dd.clone());
        assert!(core.pair(again));
        assert_eq!(new(), Some(dd.clone()));
        core.forget(dd);
        assert_eq!(new(), None);
    }

    #[test]
    fn each_computer_has_the_version_it_said() {
        let (phone, _) = two();
        let versions = || {
            let all = phone.core.computers();
            all.into_iter().map(|c| c.version).collect::<Vec<_>>()
        };
        assert_eq!(versions(), ["", ""]);
        phone.hear(NetMsg::Version("0.5.0".into()));
        phone.hear(NetMsg::Offline(Link::Offline { why: "".into() }));
        // Still known while it is away.
        assert_eq!(versions(), ["0.5.0", ""]);
    }

    #[test]
    fn a_lasting_token_is_saved_at_once() {
        let (phone, _) = two();
        let json = serde_json::to_string(&silent("cc", "t")).unwrap();
        assert!(phone.core.pair(json));
        assert!(!phone.core.trying());
        assert_eq!(saved(&phone)[2], row("cc", "t", true));
    }

    #[test]
    fn dictation_does_not_cross_computers() {
        // Switched while the words are on their way, and once they have come.
        for came in [false, true] {
            let (phone, [_, b]) = two();
            let core = &phone.core;
            core.open("a".into());
            phone.asked();
            let words = core.dictate(vec![0; 4], Polish::Verbatim, String::new(), true);
            let server = async {
                let (id, _) = phone.requests.recv().await.unwrap();
                if came {
                    phone.hear(NetMsg::Response(id, Ok(Response::Text("hi".into()))));
                }
                core.switch_to(b.clone());
            };
            let (result, ()) = smol::block_on(smol::future::zip(words, server));
            assert_eq!(result.unwrap_err().to_string(), ELSEWHERE);
            assert_eq!(lock(&core.inner).hold, None);
            core.open("a".into());
            assert_eq!(core.text(), "");
        }
    }

    #[test]
    fn a_computer_too_old_to_ask_is_only_mentioned_when_it_cannot_be_talked_to() {
        let phone = Phone::new(Vec::new());
        assert_eq!(phone.note_in(Link::Online, Known::TooOld), None);
        let said = phone.note_in(Link::OldComputer, Known::TooOld).unwrap();
        assert!(said.starts_with("Too old"), "{said}");
    }

    /// A turn of the thread "a" that can be undone.
    fn turn(id: &str, usage: Option<bunshn_protocol::Usage>) -> bunshn_protocol::TurnInfo {
        bunshn_protocol::TurnInfo {
            turn_id: bunshn_protocol::TurnId(id.into()),
            thread_id: tid("a"),
            has_checkpoint: true,
            usage,
            ..crate::log::tests::turn(Some(true), false)
        }
    }

    impl Phone {
        /// The thread "a" is open. The user said "zero" before the page that is loaded, and "one"
        /// and "two" in it.
        fn talked(&self, turns: Vec<bunshn_protocol::TurnInfo>) {
            self.asked();
            self.core.open("a".into());
            let all: Vec<_> = std::iter::from_fn(|| self.requests.try_recv().ok()).collect();
            for (id, req) in all {
                let answer = match req {
                    Request::GetTurns { .. } => Response::Turns(turns.clone()),
                    Request::GetTimelinePage { .. } => Response::TimelinePage {
                        timeline: Timeline {
                            messages: vec![msg(3, Role::User, "one"), msg(4, Role::User, "two")],
                            tool_calls: vec![],
                            approvals: vec![],
                            plan: None,
                            plan_after_message_id: None,
                            handoffs: vec![],
                            notes: Vec::new(),
                        },
                        more: true,
                        users_before: 1,
                    },
                    _ => continue,
                };
                self.hear(NetMsg::Response(id, Ok(answer)));
            }
        }

        fn said(&self) -> Vec<Option<(u32, bool)>> {
            let of = |s: chat::Shown| s.said.map(|s| (s.nth, s.edit));
            self.chat().items.into_iter().map(of).collect()
        }

        fn status(&self, status: ThreadStatus) {
            let t = Thread {
                status,
                ..thread("a", "p", 9)
            };
            self.hear(NetMsg::Event(Event::ThreadUpdated(t)));
        }
    }

    #[test]
    fn a_message_is_edited_from_where_it_was_said() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        let mut turns = vec![turn("t0", None), turn("t1", None), turn("t2", None)];
        turns[1].has_checkpoint = false;
        phone.talked(turns);
        assert_eq!(phone.said(), [Some((1, false)), Some((2, true))]);
        // Not in the middle of a turn.
        phone.status(ThreadStatus::Working);
        assert_eq!(phone.said(), [None, None]);
        phone.status(ThreadStatus::Idle);

        core.typed("typed since".into());
        phone.asked();
        core.edit_from(2);
        let (asked, id) = phone.asked();
        let rewind = Request::RewindToTurn {
            thread_id: tid("a"),
            turn_id: bunshn_protocol::TurnId("t2".into()),
        };
        assert_eq!(asked, [rewind]);
        // Only once it is undone does the text come back.
        assert_eq!(core.text(), "typed since");
        phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
        assert_eq!(core.text(), "two\ntyped since");
    }

    #[test]
    fn a_fork_starts_before_a_message_and_goes_back_to_where_it_came_from() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        phone.talked(vec![]);
        core.fork_from(1);
        assert_eq!(core.text(), "one");
        assert_eq!(phone.chat().title, "Fork of a");
        assert!(phone.chat().setup.is_some());
        // An edit of it is still there the next time.
        core.typed("one, but better".into());
        core.leave();
        assert_eq!(phone.chat().thread_id, "a");
        core.fork_from(1);
        assert_eq!(core.text(), "one, but better");

        phone.asked();
        core.send();
        let (asked, id) = phone.asked();
        let Some(Request::StartThread(u)) = asked.last() else {
            panic!("{asked:?}")
        };
        assert_eq!(u.to, MessageTo::Child(ChildOf::Fork(tid("a"), Some(1))));
        let made = Thread {
            parent_id: Some(tid("a")),
            ..thread("fork", "p", 5)
        };
        phone.hear(NetMsg::Response(id, Ok(Response::Thread(made))));
        assert_eq!(phone.chat().thread_id, "fork");
        core.leave();
        assert_eq!(phone.chat().thread_id, "a");
        core.leave();
        assert!(core.chat(Detail::ShowAll).is_none());

        // From the list, Back goes to the list.
        core.sub_thread("b".into());
        assert_eq!(phone.chat().title, "New sub-thread of b");
        core.leave();
        assert!(core.chat(Detail::ShowAll).is_none());
    }

    #[test]
    fn a_message_that_is_edited_keeps_its_files() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        phone.talked(vec![]);
        let full = bunshn_protocol::with_attachments(&["/d/1/b.txt".into()], "look");
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id: tid("a"),
            role: Role::User,
            text: full.clone(),
            message_id: None,
        }));
        let has = || {
            let files = phone.chat().files.into_iter().map(|f| f.name);
            (core.text(), files.collect::<Vec<_>>())
        };
        let whole = ("look".to_owned(), vec!["b.txt".to_owned()]);
        phone.asked();
        core.retry(false);
        let again = Request::SendPrompt {
            thread_id: tid("a"),
            text: full,
        };
        assert_eq!(phone.asked().0, [again]);
        core.fork_from(3);
        assert_eq!(has(), whole);
    }

    #[test]
    fn a_failed_message_is_sent_again() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        phone.talked(vec![]);
        let end = Event::TurnCompleted {
            thread_id: tid("a"),
            turn_id: bunshn_protocol::TurnId("t2".into()),
            ok: false,
            error: Some("no".into()),
            usage: None,
        };
        phone.hear(NetMsg::Event(end));
        let failed = phone.items().pop();
        assert!(matches!(failed, Some(Item::Again { .. })));
        core.typed("typed since".into());
        core.save();
        phone.asked();
        core.retry(false);
        let again = Request::SendPrompt {
            thread_id: tid("a"),
            text: "two".into(),
        };
        assert_eq!(phone.asked().0, [again]);
        assert_eq!(core.text(), "typed since");
        // It is on its way: not twice.
        core.retry(false);
        assert!(phone.asked().0.is_empty());
    }

    #[test]
    fn a_failed_turn_says_why_and_is_gone_on_with_once() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        phone.talked(vec![]);
        let end = Event::TurnCompleted {
            thread_id: tid("a"),
            turn_id: bunshn_protocol::TurnId("t2".into()),
            ok: false,
            error: Some("API Error: overloaded".into()),
            usage: None,
        };
        phone.hear(NetMsg::Event(end));
        let failed = |i: &ListItem| matches!(i, ListItem::Thread { failed: true, .. });
        assert!(core.threads(true, false, false).iter().any(failed));
        let Some(Item::Again { why, said }) = phone.items().pop() else {
            panic!("no card");
        };
        assert_eq!(why, "The agent stopped: its service is overloaded.");
        assert_eq!(said, "Turn failed: API Error: overloaded");
        phone.asked();
        core.try_again();
        core.try_again();
        let go = Request::GoOn {
            thread_id: tid("a"),
            provider: None,
        };
        assert_eq!(phone.asked().0, [go]);
    }

    /// As after a restart of the app: the failure was not heard, only what the computer says on
    /// a new connection, before the chat is opened.
    #[test]
    fn a_new_connection_shows_the_mark_and_the_card_of_a_failed_turn() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        let failed = bunshn_protocol::FailedTurn {
            thread_id: tid("a"),
            turn_id: bunshn_protocol::TurnId("t2".into()),
            error: "API Error: overloaded".into(),
        };
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::FailedTurns(vec![failed])));
        phone.talked(vec![bunshn_protocol::TurnInfo {
            turn_id: bunshn_protocol::TurnId("t2".into()),
            thread_id: tid("a"),
            started_at: 0,
            finished_at: Some(1),
            ok: Some(false),
            has_checkpoint: false,
            reverted: false,
            files_changed: 0,
            additions: 0,
            deletions: 0,
            usage: None,
        }]);
        let marked = |i: &ListItem| matches!(i, ListItem::Thread { failed: true, .. });
        assert!(core.threads(true, false, false).iter().any(marked));
        let Some(Item::Again { why, said }) = phone.items().pop() else {
            panic!("no card");
        };
        assert_eq!(why, "The agent stopped: its service is overloaded.");
        assert_eq!(said, "Turn failed: API Error: overloaded");
        phone.asked();
        core.try_again();
        core.try_again();
        let go = Request::GoOn {
            thread_id: tid("a"),
            provider: None,
        };
        assert_eq!(phone.asked().0, [go]);
        // The computer has none any more: the mark is out of date.
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::FailedTurns(Vec::new())));
        assert!(!core.threads(true, false, false).iter().any(marked));
    }

    #[test]
    fn a_signed_out_agent_keeps_the_message_in_the_box() {
        let phone = Phone::new(vec![]);
        // A computer that takes messages to send later: this one is not to go there either.
        phone.keeps();
        let core = &phone.core;
        phone.talked(vec![]);
        let end = Event::TurnCompleted {
            thread_id: tid("a"),
            turn_id: bunshn_protocol::TurnId("t2".into()),
            ok: false,
            error: Some("Not logged in".into()),
            usage: None,
        };
        phone.hear(NetMsg::Event(end));
        let (asked, id) = phone.asked();
        let account = |r: &Request| matches!(r, Request::PlanLimits { again: true, .. });
        assert!(asked.iter().any(account), "{asked:?}");
        assert_eq!(phone.chat().signed_out, "");
        let out = Response::PlanLimits(bunshn_protocol::AccountLimits {
            provider: Provider::ClaudeCode,
            plan: None,
            state: bunshn_protocol::LimitState::Unknown("Claude Code is not signed in.".into()),
            read_at: 1,
            now: 1,
            account: None,
        });
        phone.hear(NetMsg::Response(id, Ok(out)));
        assert_eq!(phone.chat().signed_out, "Claude Code");
        assert_eq!(phone.chat().sign_in, "claude auth login");
        core.typed("Now the docs".into());
        core.send();
        let sent = phone.asked().0;
        assert!(sent.iter().all(account), "{sent:?}");
        assert_eq!(core.text(), "Now the docs");
    }

    #[test]
    fn what_a_thread_used_is_summed_up() {
        let used = |input, output, cost_usd, context_used| {
            Some(bunshn_protocol::Usage {
                input_tokens: input,
                output_tokens: output,
                cost_usd,
                context_used,
                context_window: Some(200_000),
            })
        };
        let phone = Phone::new(vec![]);
        phone.talked(vec![
            turn("t0", used(10_000, 500, 0.25, Some(20_000))),
            turn("t1", None),
            turn("t2", used(8_900, 450, 0.17, Some(48_200))),
        ]);
        let now = phone.chat().used.unwrap();
        let context = now.context.unwrap();
        assert_eq!((&*context.words, context.percent), ("48.2k of 200k", 24));
        assert_eq!((&*now.cost, now.turns), ("$0.42", 2));
        assert_eq!((&*now.input, &*now.output), ("18.9k", "950"));
        // Cleared, it holds nothing; what it cost stays.
        phone.hear(NetMsg::Event(Event::MessageAppended {
            thread_id: tid("a"),
            role: Role::System,
            text: bunshn_protocol::CONTEXT_CLEARED.into(),
            message_id: None,
        }));
        let now = phone.chat().used.unwrap();
        assert_eq!((now.context, &*now.cost), (None, "$0.42"));
    }

    #[test]
    fn a_no_says_what_to_do_instead() {
        let phone = waiting(vec![wants("Bash", r#"{"command":"rm -r x"}"#)]);
        phone.core.deny("ap".into(), " Move it away ".into());
        let (asked, id) = phone.asked();
        let no = Request::AnswerApproval {
            approval_id: ApprovalId("ap".into()),
            decision: ApprovalDecision::Deny,
            message: Some("Move it away".into()),
        };
        assert_eq!(asked, [no]);
        // Refused, the words are in the message box of the thread that asked.
        let (code, message) = (ErrorCode::BadRequest, "gone".to_owned());
        phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
        phone.core.open("kid".into());
        assert_eq!(phone.core.text(), "Move it away");
    }

    #[test]
    fn a_word_is_completed_with_what_the_harness_has() {
        use bunshn_protocol::{CommandInfo, CommandKind};
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        phone.asked();
        // The smiley is two units, and four bytes.
        let text = "\u{1f600} @ex now".to_owned();
        assert_eq!(core.completing(text.clone(), 1), None);
        core.ask_commands();
        assert!(core.completing(text.clone(), 6).unwrap().loading);
        core.ask_commands();
        let (asked, id) = phone.asked();
        let list = Request::ListCommands {
            project_id: ProjectId("p".into()),
            provider: Provider::ClaudeCode,
        };
        assert_eq!(asked, [list]);
        let info = CommandInfo {
            name: "explore".into(),
            description: Some("Looks around".into()),
            kind: CommandKind::Agent,
            text: "@agent-explore".into(),
        };
        phone.hear(NetMsg::Response(id, Ok(Response::Commands(vec![info]))));
        let now = core.completing(text, 6).unwrap();
        assert_eq!((now.start, now.end, now.loading), (3, 6, false));
        assert_eq!(now.items[0].text, "@agent-explore");
        assert_eq!(core.completing("mail a@ex".into(), 9), None);
    }

    /// What the server says of a thread with these open.
    fn page(asked: Vec<Event>) -> Response {
        let mut approvals = vec![];
        for e in &asked {
            crate::log::note_ask(&mut approvals, e);
        }
        Response::TimelinePage {
            timeline: Timeline {
                messages: vec![],
                tool_calls: vec![],
                approvals,
                plan: None,
                plan_after_message_id: None,
                handoffs: vec![],
                notes: Vec::new(),
            },
            more: false,
            users_before: 0,
        }
    }

    fn done(id: &str) -> Event {
        Event::ApprovalResolved {
            approval_id: ApprovalId(id.into()),
            decision: ApprovalDecision::AllowOnce,
            thread_id: tid("a"),
        }
    }

    fn wants_of(thread: &str, id: &str, command: &str) -> Event {
        Event::ApprovalRequested {
            thread_id: tid(thread),
            approval_id: ApprovalId(id.into()),
            tool_name: "Bash".into(),
            input_summary: "".into(),
            input_json: serde_json::json!({ "command": command }).to_string(),
            call_id: None,
        }
    }

    impl Phone {
        /// Which of the notifications of the computer in use no longer hold.
        fn outdated(&self, keys: &[&str]) -> Vec<String> {
            let keys = keys.iter().map(|k| (*k).to_owned()).collect();
            self.core.outdated("aa".repeat(32), keys)
        }

        /// What the alert says when "a" wants to run `command`.
        fn told_of(room: Room, command: &str) -> watch::AlertAsk {
            let phone = Phone::new(vec![]);
            phone.core.notes_have(room.width, room.scale);
            phone.hear(NetMsg::Event(wants_of("a", "one", command)));
            phone.status(ThreadStatus::NeedsYou);
            let told = phone.told.4.lock().unwrap().pop().unwrap();
            told.ask.unwrap()
        }

        /// The alerts since the last look: the thread, what it asks and if it can be allowed.
        fn alerts(&self) -> Vec<(String, String, bool)> {
            let all = std::mem::take(&mut *self.told.4.lock().unwrap());
            let ask = |a: Alert| {
                let (id, allow) = a.ask.map_or(Default::default(), |a| (a.id, a.allow));
                (a.thread_id, id, allow)
            };
            all.into_iter().map(ask).collect()
        }
    }

    #[test]
    fn an_alert_is_about_what_is_asked_now() {
        let phone = Phone::new(vec![]);
        let is = |id: &str, allow| ("a".to_owned(), id.to_owned(), allow);
        let hear = |e| phone.hear(NetMsg::Event(e));
        hear(wants_of("a", "one", "ls"));
        assert_eq!(phone.alerts(), []);
        phone.status(ThreadStatus::NeedsYou);
        assert_eq!(phone.alerts(), [is("one", true)]);
        // Another one waits behind it, and is told when it is next. It is too long to show whole.
        hear(wants_of("a", "two", &"ls -la\n".repeat(40)));
        assert_eq!(phone.alerts(), []);
        hear(Event::ApprovalResolved {
            approval_id: ApprovalId("one".into()),
            decision: ApprovalDecision::AllowOnce,
            thread_id: tid("a"),
        });
        assert_eq!(phone.alerts(), [is("two", false)]);
        // Meanwhile it was answered elsewhere, and the thread asks something else.
        phone.hear(gone());
        let asks = Thread {
            status: ThreadStatus::NeedsYou,
            ..thread("a", "p", 9)
        };
        let now = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![asks],
            ..Default::default()
        };
        phone.asked();
        phone.hear(NetMsg::Online(Some(now), vec![]));
        let (asked, id) = phone.asked();
        assert_eq!(asked.last(), Some(&watch::open_asks(tid("a"))));
        let open = |id: &str| page(vec![wants_of("a", id, "make")]);
        assert_eq!(phone.alerts(), []);
        phone.hear(NetMsg::Response(id, Ok(open("three"))));
        assert_eq!(phone.alerts(), [is("three", true)]);
    }

    #[test]
    fn what_goes_on_in_another_line_is_not_allowed_from_an_alert() {
        // On one row the second line would be part of the comment.
        let ask = Phone::told_of(PHONE, "true #\nrm -rf x");
        assert!(!ask.allow && ask.deny);
        assert!(
            ask.folded.contains("$ true # ⏎   rm -rf x"),
            "{}",
            ask.folded
        );
        assert!(ask.text.contains("$ true # ⏎\n  rm -rf x"), "{}", ask.text);
        assert!(Phone::told_of(PHONE, "true").allow);
    }

    #[test]
    fn what_the_screen_may_cut_is_not_allowed_from_an_alert() {
        let w = |n| "W".repeat(n);
        let words = |n: usize| vec!["WWWWWWWWWWW"; n].join(" ");
        let at = |scale, command: &str| Phone::told_of(Room { scale, ..PHONE }, command).allow;
        // The title and the folder take a row each, and "$ " a part of one.
        assert!(at(1.0, &w(60)) && !at(1.0, &w(90)));
        assert!(at(
            1.0,
            "touch a.txt && echo a line that is not short, but is a usual one"
        ));
        // Words that leave a part of each row empty.
        assert!(!at(1.0, &words(8)));
        assert!(at(1.3, &w(12)) && !at(1.3, &w(18)));
        assert!(!at(2.0, "ls"), "the largest text");
        for odd in [8.0, 1e9, f32::NAN, f32::INFINITY] {
            assert!(!at(odd, "ls"), "{odd}");
        }
        // Before the app has said how much room there is.
        assert!(!Phone::told_of(Room::default(), "ls").allow);
    }

    #[test]
    fn the_next_ask_has_a_notification_of_its_own() {
        let phone = Phone::new(vec![]);
        let hear = |e| phone.hear(NetMsg::Event(e));
        let keys = || {
            let all = std::mem::take(&mut *phone.told.4.lock().unwrap());
            all.into_iter().map(|a| a.key).collect::<Vec<_>>()
        };
        hear(wants_of("a", "one", "ls"));
        hear(wants_of("a", "two", "rm x"));
        phone.status(ThreadStatus::NeedsYou);
        assert_eq!(keys(), ["a/one"]);
        assert_eq!(phone.outdated(&["a/one", "a/"]), ["a/"]);
        phone.told.2.lock().unwrap().clear();
        // Answered on the computer. A late answer to it finds that it is over, and its notification
        // goes, though the thread still asks something.
        hear(done("one"));
        assert_eq!(phone.told.2.lock().unwrap().len(), 1);
        assert_eq!(phone.outdated(&["a/one", "a/two"]), ["a/one"]);
        assert_eq!(keys(), ["a/two"]);
        // Nothing of a computer that is gone holds, and of one that has not spoken yet, all.
        let gone = phone.core.outdated("cc".repeat(32), vec!["a/two".into()]);
        assert_eq!(gone, ["a/two"]);
        lock(&phone.core.inner).state = State::default();
        assert!(phone.outdated(&["a/one"]).is_empty());
    }

    #[test]
    fn asks_that_did_not_come_are_asked_for_again() {
        let phone = Phone::new(vec![]);
        phone.asked();
        phone.hear(gone());
        let asks = Thread {
            status: ThreadStatus::NeedsYou,
            ..thread("a", "p", 9)
        };
        let now = Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![asks],
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(now), vec![]));
        let asked = || phone.asked();
        assert_eq!(asked().0, [watch::open_asks(tid("a"))]);
        // The link goes before the answer comes, and the next one only brings what was missed.
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        let (again, id) = asked();
        assert_eq!(again, [watch::open_asks(tid("a"))]);
        // Until it is known, no notification of the thread is taken away.
        assert_eq!(phone.outdated(&["a/one", "b/one"]), ["b/one"]);
        assert_eq!(phone.alerts(), []);
        let answer = page(vec![wants_of("a", "two", "ls")]);
        phone.hear(NetMsg::Response(id, Ok(answer)));
        assert_eq!(phone.alerts(), [("a".into(), "two".into(), true)]);
        assert_eq!(phone.outdated(&["a/one", "a/two"]), ["a/one"]);
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(asked().0, []);
    }

    impl Phone {
        /// Connects to the computer in use, where these threads ask a thing each.
        fn list_asks(&self, asks: &[(&str, &str)]) {
            let its = |(id, _): &(&str, &str)| Thread {
                status: ThreadStatus::NeedsYou,
                ..thread(id, "p", 9)
            };
            let now = Snapshot {
                projects: vec![project("p", "Shop")],
                threads: asks.iter().map(its).collect(),
                ..Default::default()
            };
            self.hear(NetMsg::Online(Some(now), vec![]));
            self.answer_asks(asks);
        }

        /// The computer says what the threads ask that it was asked about.
        fn answer_asks(&self, asks: &[(&str, &str)]) {
            for (id, req) in std::iter::from_fn(|| self.requests.try_recv().ok()) {
                let Request::GetTimelinePage { thread_id, .. } = req else {
                    continue;
                };
                let (of, ask) = asks.iter().find(|(of, _)| *of == thread_id.0).unwrap();
                let answer = page(vec![wants_of(of, ask, "ls")]);
                self.hear(NetMsg::Response(id, Ok(answer)));
            }
        }

        /// What goes, what is said, and whether something is left without a notification.
        fn review(&self, up: &[&str]) -> (Vec<String>, Vec<String>, bool) {
            let up = up.iter().map(|k| (*k).to_owned()).collect();
            let r = self.core.review("aa".repeat(32), up);
            let keys = r.alerts.into_iter().map(|a| a.key).collect();
            (r.gone, keys, r.more)
        }

        /// The app is started again, or the computer is switched to again.
        fn restart(&self) {
            self.requests.try_recv().ok();
            lock(&self.core.inner).state = State::default();
        }
    }

    #[test]
    fn what_is_asked_in_the_place_of_a_withdrawn_alert_is_told() {
        let phone = Phone::new(vec![]);
        phone.restart();
        // "a/one" is still up from before. Until the computer has spoken, it stays.
        assert_eq!(phone.review(&["a/one"]), (vec![], vec![], true));
        phone.list_asks(&[("a", "two")]);
        assert_eq!(phone.alerts(), []);
        assert_eq!(
            phone.review(&["a/one"]),
            (vec!["a/one".into()], vec!["a/two".into()], false)
        );
        assert_eq!(phone.review(&["a/two"]), (vec![], vec![], false));
        // One that the user has swiped away does not come back.
        assert_eq!(phone.review(&[]), (vec![], vec![], false));
        // Answered, the thread waits for nothing until its turn goes on.
        phone.hear(NetMsg::Event(done("two")));
        let (gone, now, _) = phone.review(&["a/two"]);
        assert_eq!((gone, now), (vec!["a/two".into()], vec![]));
    }

    #[test]
    fn what_was_asked_while_the_app_was_away_is_told() {
        let phone = Phone::new(vec![]);
        // The app starts, and nothing is up.
        phone.restart();
        phone.list_asks(&[("a", "one")]);
        assert_eq!(phone.review(&[]), (vec![], vec!["a/one".into()], false));
        // It is swiped away, and the computer is switched to again: only what is new is told.
        assert!(phone.review(&[]).1.is_empty());
        phone.restart();
        phone.list_asks(&[("a", "one"), ("b", "two")]);
        assert_eq!(phone.review(&[]), (vec![], vec!["b/two".into()], false));
        // So is what comes with the list after the link was gone.
        phone.hear(gone());
        phone.list_asks(&[("a", "three"), ("b", "two")]);
        assert_eq!(phone.review(&["b/two"]).1, ["a/three"]);

        // The computer does not say what it asks: it needs the user all the same.
        phone.restart();
        phone.alerts();
        let waits = Snapshot {
            threads: vec![Thread {
                status: ThreadStatus::NeedsYou,
                ..thread("a", "p", 9)
            }],
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(waits), vec![]));
        let (_, id) = phone.asked();
        let (code, message) = (ErrorCode::BadRequest, "no".to_owned());
        phone.hear(NetMsg::Response(id, Err(ProtoError { code, message })));
        assert_eq!(phone.alerts(), [("a".into(), "".into(), false)]);
    }

    #[test]
    fn what_had_no_place_is_told_when_there_is_one() {
        let phone = Phone::new(vec![]);
        phone.restart();
        let (ids, asks): (Vec<_>, Vec<_>) = (0..11).map(|n| (format!("t{n}"), "x")).unzip();
        let all: Vec<_> = ids.iter().map(String::as_str).zip(asks).collect();
        phone.list_asks(&all[..10]);
        let keys: Vec<_> = ids.iter().map(|id| format!("{id}/x")).collect();
        let keys: Vec<_> = keys.iter().map(String::as_str).collect();
        // Eight have a place, and the ninth says that there are more.
        let (_, now, more) = phone.review(&[]);
        assert_eq!(
            (now, more),
            (keys[..9].iter().map(|k| (*k).to_owned()).collect(), true)
        );
        let place = |key: &str, asking| {
            let computer = "aa".repeat(32);
            phone.core.place(computer, key.into(), asking, 0, true)
        };
        assert_eq!(place(keys[8], 8), watch::Place::More);
        assert_eq!(phone.review(&keys[..8]), (vec![], vec![], true));
        // A swipe makes room for one of the two, and an answer for the other.
        assert_eq!(phone.review(&keys[1..8]).1, ["t8/x"]);
        assert_eq!(
            phone.review(&keys[2..9]),
            (vec![], vec!["t9/x".into()], false)
        );
        // One that comes now is told by its alert, and not a second time.
        phone.alerts();
        let hear = |e| phone.hear(NetMsg::Event(e));
        let asks = Thread {
            status: ThreadStatus::NeedsYou,
            ..thread("t10", "p", 9)
        };
        hear(wants_of("t10", "x", "ls"));
        hear(Event::ThreadUpdated(asks));
        assert_eq!(phone.review(&keys[2..10]), (vec![], vec![], true));
        assert_eq!(phone.alerts().len(), 1);
        // What ends elsewhere is not left.
        phone.list_asks(&all[..8]);
        assert_eq!(phone.review(&keys[..8]), (vec![], vec![], false));
    }

    #[test]
    fn what_the_app_found_no_place_for_is_told_later() {
        let phone = Phone::new(vec![]);
        phone.restart();
        phone.list_asks(&[("a", "one"), ("b", "two")]);
        // Both are handed out, but there was no place for one after all.
        assert_eq!(phone.review(&[]).1.len(), 2);
        let place = |key: &str, asking| {
            let computer = "aa".repeat(32);
            phone.core.place(computer, key.into(), asking, 0, true)
        };
        assert_eq!(place("a/one", 7), watch::Place::Beside);
        assert_eq!(place("b/two", 8), watch::Place::More);
        assert_eq!(
            phone.review(&["a/one"]),
            (vec![], vec!["b/two".into()], false)
        );
    }

    #[test]
    fn of_very_many_threads_the_last_is_told_too() {
        let phone = Phone::new(vec![]);
        phone.restart();
        let ids: Vec<_> = (0..150).map(|n| format!("t{n}")).collect();
        let all: Vec<_> = ids.iter().map(|id| (id.as_str(), "x")).collect();
        phone.list_asks(&all);
        assert_eq!(lock(&phone.core.inner).state.asks.len(), 100);
        // The user swipes each away. What is answered makes room for what was not kept.
        let mut told = std::collections::HashSet::new();
        for _ in 0..200 {
            let (_, now, _) = phone.review(&[]);
            for key in now {
                let id = key.strip_suffix("/x").unwrap().to_owned();
                told.insert(id.clone());
                let over = Event::ThreadUpdated(thread(&id, "p", 10));
                phone.hear(NetMsg::Event(Event::ApprovalResolved {
                    approval_id: ApprovalId("x".into()),
                    decision: ApprovalDecision::AllowOnce,
                    thread_id: tid(&id),
                }));
                phone.hear(NetMsg::Event(over));
                phone.answer_asks(&all);
            }
        }
        assert_eq!(told.len(), 150);
    }

    #[test]
    fn a_line_break_in_a_name_is_not_allowed_from_an_alert() {
        let told = |tool: &str, input: serde_json::Value| {
            let phone = Phone::new(vec![]);
            phone.hear(NetMsg::Event(Event::ApprovalRequested {
                thread_id: tid("a"),
                approval_id: ApprovalId("one".into()),
                tool_name: tool.into(),
                input_summary: "".into(),
                input_json: input.to_string(),
                call_id: None,
            }));
            phone.status(ThreadStatus::NeedsYou);
            let told = phone.told.4.lock().unwrap().pop().unwrap();
            told.ask.unwrap()
        };
        let run = |cwd: &str| told("Bash", serde_json::json!({"command": "rm x", "cwd": cwd}));
        assert!(run("/a").allow);
        let ask = run(".\n$ true");
        assert!(!ask.allow);
        assert!(ask.text.contains(". ⏎\n$ true ⏎\n$ rm x"), "{}", ask.text);
        assert!(ask.folded.contains(". ⏎ $ true ⏎ $ rm x"), "{}", ask.folded);
        let edit = |path: &str| {
            told(
                "Edit",
                serde_json::json!({"file_path": path, "new_string": "x"}),
            )
        };
        assert!(edit("a.txt").allow);
        assert!(!edit("a.txt\n+ y").allow);
        assert!(!told("Zoom\nin", serde_json::json!({"level": "2"})).allow);
        // A no would send the prompt: only the app says so.
        let settings = told(
            bunshn_client::words::PROJECT_ASK,
            serde_json::json!({"Project": "x"}),
        );
        assert!(!settings.allow && !settings.deny);
        // Nor what puts a text in the place of all that a file has: that is not shown.
        for text in ["x", "", "\n", " "] {
            let input = serde_json::json!({"file_path": "a.txt", "content": text});
            let ask = told("Write", input);
            assert!(!ask.allow && ask.deny, "{text:?}");
            let title = match text {
                "" => "Make this file empty?",
                _ => "Replace the whole file?",
            };
            assert!(ask.text.starts_with(title), "{}", ask.text);
        }
        let other = serde_json::json!({"path": "a.txt", "content": "x"});
        assert!(!told("mcp__files__write_file", other).allow);
        // Nor what is to change a file without a line that says how.
        assert!(!told("patch", serde_json::json!({"path": "a", "diff": ""})).allow);
    }

    /// The app on screen and a new network reach every computer; several of them in a row are one.
    #[test]
    fn opening_the_app_and_a_new_network_end_every_wait() {
        let (phone, [_, b]) = two();
        let core = &phone.core;
        let (net, _requests, used) = Net::queue();
        let (other, _others, watched) = Net::queue();
        {
            let mut me = lock(&core.inner);
            me.net = Some(net);
            me.watches.insert(b, Watch::new(other, 7));
        }
        let signals: [&dyn Fn(); 2] = [&|| core.wake(), &|| core.network(true)];
        for signal in signals {
            (0..5).for_each(|_| signal());
            for woken in [&used, &watched] {
                assert!(woken.try_recv().is_ok());
                assert!(woken.try_recv().is_err());
            }
        }
    }

    #[test]
    fn a_computer_that_is_not_in_use_keeps_little() {
        let (phone, [_, b]) = two();
        let core = &phone.core;
        let (net, _requests, _) = Net::queue();
        lock(&core.inner)
            .watches
            .insert(b.clone(), Watch::new(net, 7));
        let hear = |msg| watch::on_watch(&core.inner, &core.listener, &core.dir, 7, &b, msg);
        let large = "x".repeat(10_000);
        let is = |n: i64, status| Thread {
            status,
            title: large.clone(),
            branch: Some(large.clone()),
            workspace: bunshn_protocol::Workspace::Folder {
                path: large.clone(),
            },
            ..thread(&format!("t{n}"), "p", n)
        };
        let mut threads: Vec<_> = (0..1500).map(|n| is(n, ThreadStatus::Idle)).collect();
        // The oldest, but it waits.
        threads[0].status = ThreadStatus::NeedsYou;
        let mut its = project("p", "Shop");
        its.steering = large.clone();
        let all = Snapshot {
            projects: vec![its],
            threads,
            ..Default::default()
        };
        hear(NetMsg::Online(Some(all), vec![]));
        let kept = || {
            let me = lock(&core.inner);
            let state = &me.watches[&b].state;
            let ids: Vec<_> = state.threads.iter().map(|t| t.id.0.clone()).collect();
            (
                ids,
                format!("{:?}{:?}", state.threads, state.projects).len(),
            )
        };
        let (ids, size) = kept();
        assert_eq!(ids.len(), 1000);
        assert!(ids.contains(&"t0".into()) && ids.contains(&"t1499".into()));
        assert!(size < 2_000_000, "{size}");
        // One that was dropped is still told of when it asks something.
        phone.alerts();
        hear(NetMsg::Event(Event::ThreadUpdated(is(
            1,
            ThreadStatus::NeedsYou,
        ))));
        assert_eq!(phone.alerts().len(), 1);
        assert_eq!(kept().0.len(), 1000);
    }

    #[test]
    fn a_computer_cannot_fill_the_phone_with_asks() {
        let phone = Phone::new(vec![]);
        let hear = |e| phone.hear(NetMsg::Event(e));
        // Too large to keep: it is for the app.
        hear(wants_of("a", "0", &"x".repeat(1 << 20)));
        for n in 1..50 {
            hear(wants_of("a", &n.to_string(), "ls"));
        }
        hear(wants_of("a", &"i".repeat(1 << 20), "ls"));
        assert!(format!("{:?}", lock(&phone.core.inner).state.asks).len() < 5000);
        phone.status(ThreadStatus::NeedsYou);
        let told = phone.told.4.lock().unwrap().pop().unwrap();
        let ask = told.ask.unwrap();
        assert_eq!(
            (&*ask.text, ask.allow),
            ("Open the app to see what it asks", false)
        );
        // Once those that were kept are answered, the computer says which are left.
        phone.asked();
        for n in 0..8 {
            hear(done(&n.to_string()));
        }
        let (asked, id) = phone.asked();
        assert_eq!(asked, [watch::open_asks(tid("a"))]);
        phone.alerts();
        let left = page(vec![wants_of("a", "8", "ls")]);
        phone.hear(NetMsg::Response(id, Ok(left)));
        assert_eq!(phone.alerts(), [("a".into(), "8".into(), true)]);
        // Many threads.
        for n in 0..200 {
            hear(wants_of(&format!("t{n}"), "x", "ls"));
        }
        assert_eq!(lock(&phone.core.inner).state.asks.len(), 100);
        // And a title that no notification can take.
        let named = Thread {
            status: ThreadStatus::NeedsYou,
            title: "t".repeat(1 << 20),
            ..thread("b", "p", 1)
        };
        hear(Event::ThreadUpdated(named));
        let told = phone.told.4.lock().unwrap().pop().unwrap();
        assert!(told.title.len() < 300);
    }

    #[test]
    fn a_computer_leaves_room_for_the_notifications_of_others() {
        use watch::Place::{Beside, Instead, More, Nowhere};
        let (phone, _) = two();
        let core = &phone.core;
        let place = |asking, ended, needs_you| {
            core.place("aa".repeat(32), "a/x".into(), asking, ended, needs_you)
        };
        assert_eq!(place(7, 0, true), Beside);
        assert_eq!(place(8, 0, true), More);
        assert_eq!(place(8, 0, false), Nowhere);
        // What asks something goes before what is over.
        assert_eq!(place(1, 7, true), Instead);
        for n in 10..40 {
            let its = pairing(&n.to_string(), "t");
            lock(&core.inner).computers.put(its);
        }
        assert_eq!((place(0, 0, true), place(1, 0, true)), (Beside, More));
    }

    #[test]
    fn the_list_of_computers_says_what_is_wrong_with_each() {
        let (phone, [_, b]) = two();
        let core = &phone.core;
        let (net, _requests, woken) = Net::queue();
        lock(&core.inner)
            .watches
            .insert(b.clone(), Watch::new(net, 7));
        let hear = |msg| watch::on_watch(&core.inner, &core.listener, &core.dir, 7, &b, msg);
        let links = || core.computers().into_iter().map(|c| c.link);
        phone.told.3.lock().unwrap().clear();
        hear(NetMsg::Offline(Link::Unknown));
        assert!(links().eq([Link::Online, Link::Unknown]));
        let me = std::thread::current().id();
        assert!(phone.told.3.lock().unwrap().contains(&me), "it is drawn");
        // Another network does not help. The user may have done something about it.
        core.network(true);
        assert!(woken.try_recv().is_err());
        core.wake();
        assert!(woken.try_recv().is_ok());
        // Where another Bunshn answers, it does.
        hear(NetMsg::Offline(Link::Other));
        core.network(true);
        assert!(woken.try_recv().is_ok());
        hear(NetMsg::Offline(Link::OldComputer));
        assert!(links().eq([Link::Online, Link::OldComputer]));
        // A token that comes late, over the connection before, is tried at once.
        let late = NetMsg::Paired(silent("bb", "late"));
        watch::on_watch(&core.inner, &core.listener, &core.dir, 6, &b, late);
        assert!(woken.try_recv().is_ok());
        assert_eq!(saved_token(&core.inner, &b)().as_deref(), Some("late"));
    }

    #[test]
    fn a_folded_alert_shows_all_that_it_allows_or_says_so() {
        let folded = |command: &str| {
            let ask = Phone::told_of(PHONE, command);
            assert!(ask.allow && ask.text.contains(command));
            ask.folded
        };
        assert_eq!(folded("ls"), "Run command? ⏎ /Shop ⏎ $ ls");
        let long = folded("echo all of this is harmless && rm -rf .");
        assert_eq!(long, "Asks to do something: expand to read it");
    }

    #[test]
    fn a_computer_that_is_not_in_use_asks_and_is_answered() {
        let (phone, [_, b]) = two();
        let core = &phone.core;
        let (net, requests, _) = Net::queue();
        lock(&core.inner)
            .watches
            .insert(b.clone(), Watch::new(net, 7));
        let hear_as = |no, msg| {
            watch::on_watch(&core.inner, &core.listener, &core.dir, no, &b, msg);
        };
        let hear = |msg| hear_as(7, msg);
        phone.alerts();
        let is = |status| Thread {
            status,
            ..thread("far", "q", 1)
        };
        let all = Snapshot {
            projects: vec![project("q", "Far")],
            threads: vec![is(ThreadStatus::Working)],
            ..Default::default()
        };
        hear(NetMsg::Online(Some(all), vec![]));
        hear(NetMsg::Event(wants_of("far", "ap", "make")));
        let asks = Event::ThreadUpdated(is(ThreadStatus::NeedsYou));
        // One that was left says nothing.
        hear_as(6, NetMsg::Event(asks.clone()));
        assert!(phone.told.4.lock().unwrap().is_empty());
        hear(NetMsg::Event(asks));
        let told = phone.told.4.lock().unwrap().pop().unwrap();
        // Until it has a place, `Core::review` knows that its alert says so.
        assert_eq!(lock(&core.inner).told[&b].get("far/ap"), Some(&false));
        assert_eq!((&*told.computer, &*told.computer_name), (&*b, "127.0.0.1"));
        assert!(told.ask.is_some_and(|a| a.allow && a.id == "ap"));
        // It is asked again for what it did not say before the connection went.
        let waits = Snapshot {
            threads: vec![is(ThreadStatus::NeedsYou)],
            ..Default::default()
        };
        hear(NetMsg::Online(Some(waits), vec![]));
        let asked = || {
            let all = std::iter::from_fn(|| requests.try_recv().ok());
            all.map(|(_, r)| r).collect::<Vec<_>>()
        };
        // It wants no text of a computer that is not on screen.
        let nothing = Request::Follow {
            threads: vec![],
            terminals: vec![],
        };
        let far = watch::open_asks(tid("far"));
        assert_eq!(asked(), [nothing.clone(), nothing.clone(), far.clone()]);
        hear(gone());
        hear(NetMsg::Online(None, vec![]));
        assert_eq!(asked(), [nothing.clone(), far]);
        let id = 5;
        hear(NetMsg::Response(id, Ok(page(vec![]))));
        // Its threads are not in the list.
        assert_eq!(core.threads(false, false, false).len(), 2);

        // The answer goes there, once there is a connection again.
        hear(gone());
        phone.told.2.lock().unwrap().clear();
        let answer = core.answer_alert(b.clone(), "ap".into(), true);
        let server = async {
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(requests.is_empty());
            hear(NetMsg::Online(None, vec![]));
            assert_eq!(requests.recv().await.unwrap().1, nothing);
            let (id, req) = requests.recv().await.unwrap();
            let yes = Request::AnswerApproval {
                approval_id: ApprovalId("ap".into()),
                decision: ApprovalDecision::AllowOnce,
                message: None,
            };
            assert_eq!(req, yes);
            hear(NetMsg::Response(id, Ok(Response::Ok)));
        };
        let (answered, ()) = smol::block_on(smol::future::zip(answer, server));
        answered.unwrap();
        // On its way when the time is over, or when the connection goes, it may arrive.
        let late = || {
            let e = smol::block_on(core.answer_alert(b.clone(), "ap".into(), false));
            e.unwrap_err().to_string()
        };
        assert!(late().starts_with("May not have been answered"));
        // Out of reach, it was never sent.
        hear(gone());
        assert_eq!(late(), "Not answered. Your computer does not answer");

        core.switch_to(b.clone());
        let me = lock(&core.inner);
        assert_eq!(me.watches.keys().collect::<Vec<_>>(), [&"aa".repeat(32)]);
    }

    /// The chat of "a" is open. "build" is under it, and "emu" under that: it asks "1". "desk", also
    /// under "a", asks "2" and "3" later on.
    fn deep() -> Phone {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        for (id, parent) in [("build", "a"), ("emu", "build"), ("desk", "a")] {
            let mut t = thread(id, "p", 3);
            t.parent_id = Some(tid(parent));
            phone.hear(NetMsg::Event(Event::ThreadCreated(t)));
        }
        phone.wait("desk", "a", &[("2", "make"), ("3", "make all")]);
        phone.wait("emu", "build", &[("1", "adb install")]);
        phone.asked();
        phone
    }

    impl Phone {
        fn wait(&self, id: &str, parent: &str, asks: &[(&str, &str)]) {
            for (ask, command) in asks {
                self.hear(NetMsg::Event(wants_of(id, ask, command)));
            }
            let mut t = thread(id, "p", 3);
            t.parent_id = Some(tid(parent));
            t.status = ThreadStatus::NeedsYou;
            self.hear(NetMsg::Event(Event::ThreadUpdated(t)));
        }

        /// The computer says what a thread asks, in full.
        fn say(&self, thread: &str, asks: &[(&str, &str)]) {
            let (asked, id) = self.asked();
            assert_eq!(asked, [watch::open_asks(tid(thread))]);
            let asks = asks.iter().map(|(id, c)| wants_of(thread, id, c));
            self.hear(NetMsg::Response(id, Ok(page(asks.collect()))));
        }

        fn sheet(&self) -> Sheet {
            self.core.sheet().unwrap()
        }

        /// Request `id` has just come up: a press answers nothing until it was there for a second.
        fn rests(&self, id: &str) {
            let sheet = self.sheet();
            assert!(sheet.loaded && !sheet.live && sheet.quiet > 0);
            assert_eq!(sheet.id, id);
            self.core.answer(id.into(), Answer::Once);
            assert_eq!(self.asked().0, []);
            self.rest();
            assert!(self.sheet().live);
        }

        /// The buttons of the sheet are on again.
        fn rest(&self) {
            let mut me = lock(&self.core.inner);
            me.state.moved = None;
            let Some(open) = me.state.reading.as_mut() else {
                return;
            };
            let read = &open.read;
            let then = Instant::now().checked_sub(asks::QUIET).unwrap();
            let mut rested = Reading::new((read.thread.clone(), read.id.clone()), then);
            if let Some(a) = &read.ask {
                rested.loaded(std::slice::from_ref(a), then);
            }
            open.read = rested;
        }
    }

    fn over(thread: &str, id: &str, decision: ApprovalDecision) -> NetMsg {
        NetMsg::Event(Event::ApprovalResolved {
            approval_id: ApprovalId(id.into()),
            decision,
            thread_id: tid(thread),
        })
    }

    #[test]
    fn what_a_grandchild_asks_reaches_the_top() {
        let phone = deep();
        let core = &phone.core;
        let strip = core.strip(vec![]).unwrap();
        assert_eq!(strip.path, ["build", "emu"]);
        assert_eq!(strip.what, "Run command?  adb install");
        assert_eq!(strip.count, 3);
        // Not what is asked on a card in sight, but the next one.
        let strip = core.strip(vec!["1".into()]).unwrap();
        assert_eq!((strip.path, strip.count), (vec!["desk".to_owned()], 2));
        let all = ["1", "2", "3"].map(str::to_owned).to_vec();
        assert_eq!(core.strip(all), None);
        // The card between the two is not done.
        let cards = phone.workers();
        let card = |id: &str| cards.iter().find(|w| w.id == id).unwrap().clone();
        let build = card("build");
        assert_eq!((&*build.below, build.asking), ("emu", 1));
        assert_eq!(build.state, WorkerState::Below);
        assert!(build.ask.is_none());
        // The oldest of its own.
        assert_eq!(card("desk").ask.unwrap().id, "2");

        // Nothing can be answered before all of it is here, whatever is kept for alerts.
        core.show_ask(Some("build".into()));
        let sheet = phone.sheet();
        assert_eq!(sheet.path, ["Shop", "a", "build", "emu"]);
        assert!(!sheet.loaded && !sheet.live && core.sheet_ask().is_none());
        core.answer("1".into(), Answer::Once);
        let read = watch::open_asks(tid("emu"));
        let (asked, id) = phone.asked();
        assert_eq!(asked, [read]);
        let all = page(vec![wants_of("emu", "1", "adb install app.apk")]);
        phone.hear(NetMsg::Response(id, Ok(all)));
        phone.rests("1");
        let sheet = phone.sheet();
        assert_eq!(
            (sheet.at, sheet.count, sheet.next),
            (1, 3, vec!["desk".to_owned()])
        );
        let ask = core.sheet_ask().unwrap();
        assert!(ask.lines.iter().any(|l| l.text == "$ adb install app.apk"));

        // The answer names that request, for good or once, and leaves the others alone.
        core.answer("1".into(), Answer::Always);
        let (asked, _) = phone.asked();
        let always = Request::AnswerApproval {
            approval_id: ApprovalId("1".into()),
            decision: ApprovalDecision::AllowAlways,
            message: None,
        };
        assert_eq!(asked, [always, watch::open_asks(tid("desk"))]);
        let sheet = phone.sheet();
        assert_eq!((&*sheet.id, sheet.at, sheet.count), ("2", 1, 2));
        assert_eq!(core.strip(vec![]).unwrap().path, ["desk"]);
    }

    #[test]
    fn a_second_press_answers_nothing() {
        let phone = deep();
        let core = &phone.core;
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        phone.rests("1");
        core.answer("1".into(), Answer::Once);
        let id = phone.asked().1;
        let all = [("2", "make"), ("3", "make all")].map(|(id, c)| wants_of("desk", id, c));
        phone.hear(NetMsg::Response(id, Ok(page(all.to_vec()))));
        phone.rests("2");
        core.answer("2".into(), Answer::Once);
        assert_eq!(phone.asked().0.len(), 2);

        // On a card the next one comes up in the same place too.
        let phone = deep();
        phone.core.answer("2".into(), Answer::Once);
        assert_eq!(phone.asked().0.len(), 1);
        phone.core.answer("3".into(), Answer::Once);
        assert_eq!(phone.asked().0, []);
        assert!(phone.core.rest() > 0);
        phone.rest();
        assert_eq!(phone.core.rest(), 0);
        phone.core.answer("3".into(), Answer::Once);
        assert_eq!(phone.asked().0.len(), 1);
    }

    /// The sheet goes, and a card of the chat is where it was: the open thread's own, or that of a
    /// thread right under it.
    #[test]
    fn a_sheet_that_closes_leaves_nothing_to_press_yet() {
        let phone = deep();
        let core = &phone.core;
        phone.hear(NetMsg::Event(wants_of("a", "9", "ls")));
        let mut a = thread("a", "p", 3);
        a.status = ThreadStatus::NeedsYou;
        phone.hear(NetMsg::Event(Event::ThreadUpdated(a)));
        phone.asked();
        // Closed.
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        core.close_ask();
        for id in ["9", "2"] {
            core.answer(id.into(), Answer::Once);
            assert_eq!(phone.asked().0, []);
        }
        // The last one below is answered: nothing comes up after it.
        for id in ["2", "3"] {
            phone.hear(over("desk", id, ApprovalDecision::AllowOnce));
        }
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        phone.rests("1");
        core.answer("1".into(), Answer::Once);
        assert_eq!(phone.asked().0.len(), 1);
        assert!(core.sheet().is_none());
        core.answer("9".into(), Answer::Once);
        assert_eq!(phone.asked().0, []);
        phone.rest();
        core.answer("9".into(), Answer::Once);
        assert_eq!(phone.asked().0.len(), 1);
    }

    /// The user is in a chat by now that does not show the request.
    #[test]
    fn a_failed_answer_is_told_in_another_chat() {
        for lost in [false, true] {
            let phone = deep();
            let core = &phone.core;
            core.show_ask(None);
            phone.say("emu", &[("1", "adb install")]);
            phone.rest();
            core.answer("1".into(), Answer::Once);
            let id = phone.asked().1 - 1;
            core.open("b".into());
            assert_eq!(phone.chat().error, "");
            let (code, message) = (ErrorCode::Internal, "disk full".to_owned());
            phone.hear(match lost {
                true => gone(),
                false => NetMsg::Response(id, Err(ProtoError { code, message })),
            });
            let error = phone.chat().error;
            let why = if lost {
                "connection was lost"
            } else {
                "disk full"
            };
            assert!(error.contains("emu") && error.contains(why), "{error}");
        }
    }

    #[test]
    fn an_answer_that_is_begun_in_the_sheet_is_kept_and_shared() {
        let phone = deep();
        let core = &phone.core;
        let to = MessageTo::Answer(tid("emu"), ApprovalId("1".into()));
        let half = |typed: &str| {
            let half = HalfAnswer {
                picks: vec![],
                typed: typed.into(),
            };
            unsent_answer(to.clone(), &[half])
        };
        let instead = || core.sheet_ask().unwrap().instead;
        let type_in = |text: &str| core.fill("1".into(), vec![vec![]], vec![text.into()]);
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        phone.asked();
        type_in("use the ot");
        core.save();
        assert_eq!(phone.asked().0, [Request::SetUnsent(half("use the ot"))]);
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(half(
            "use the ot",
        ))));
        let before = phone.sheet().filled;
        let theirs = half("use the other");
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(theirs)));
        assert_eq!(instead(), "use the other");
        assert!(phone.sheet().filled > before);
        // An answer that does not arrive leaves it there, and only there.
        phone.rest();
        core.deny("1".into(), "use the other".into());
        core.open("b".into());
        phone.hear(gone());
        let kept = |to: &MessageTo| lock(&core.inner).state.typed(to).text;
        assert_eq!(kept(&to), half("use the other").text);
        assert_eq!(kept(&MessageTo::Thread(tid("emu"))), "");
        // Over, it can still be read, but nothing more of it is kept.
        phone.hear(NetMsg::Online(None, vec![half("use the other")]));
        core.open("a".into());
        phone.asked();
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        assert_eq!(instead(), "use the other");
        phone.hear(over("emu", "1", ApprovalDecision::AllowOnce));
        assert_eq!(phone.sheet().over, "Allowed elsewhere");
        assert_eq!(instead(), "use the other");
        type_in("use the other one");
        assert_eq!(kept(&to), "");
    }

    #[test]
    fn the_arrows_bring_up_nothing_to_press_yet() {
        let phone = deep();
        let core = &phone.core;
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        phone.rests("1");
        let desk = [("2", "make"), ("3", "make all")];
        core.next_ask(false);
        phone.say("desk", &desk);
        phone.rests("2");
        core.next_ask(true);
        phone.say("emu", &[("1", "adb install")]);
        phone.rests("1");
    }

    #[test]
    fn the_strip_brings_up_nothing_to_press_yet() {
        let phone = deep();
        let core = &phone.core;
        for _ in 0..2 {
            core.show_ask(None);
            phone.say("emu", &[("1", "adb install")]);
            phone.rests("1");
            // Closed, and opened again.
            core.close_ask();
        }
    }

    #[test]
    fn a_notification_brings_up_nothing_to_press_yet() {
        let phone = deep();
        phone.core.open_ask("emu".into(), "1".into());
        phone.say("emu", &[("1", "adb install")]);
        phone.rests("1");
    }

    #[test]
    fn the_request_that_is_read_stays() {
        let phone = deep();
        let core = &phone.core;
        core.show_ask(None);
        core.next_ask(false);
        core.next_ask(true);
        core.next_ask(false);
        phone.asked();
        assert_eq!(phone.sheet().id, "2");
        // An older one comes to be known.
        phone.wait("build", "a", &[("0", "ls")]);
        let sheet = phone.sheet();
        assert_eq!((&*sheet.id, sheet.at, sheet.count), ("2", 3, 4));
        // Answered elsewhere, it says so, and the next one waits for the user.
        phone.hear(over("desk", "2", ApprovalDecision::AllowOnce));
        let sheet = phone.sheet();
        assert_eq!(
            (&*sheet.id, &*sheet.over, sheet.at),
            ("2", "Allowed elsewhere", 0)
        );
        assert!(!sheet.live);
        core.answer("2".into(), Answer::Once);
        assert_eq!(phone.asked().0, []);
        core.next_ask(false);
        assert_eq!(phone.sheet().id, "0");
        core.close_ask();
        assert!(core.sheet().is_none() && core.sheet_ask().is_none());
    }

    #[test]
    fn an_answer_that_does_not_arrive_comes_back() {
        let phone = deep();
        let core = &phone.core;
        core.show_ask(None);
        phone.say("emu", &[("1", "adb install")]);
        phone.rest();
        core.deny("1".into(), " use the other one ".into());
        // The first of two requests: what the next one says is asked for too.
        let read = phone.asked().1;
        let desk = [("2", "make"), ("3", "make all")].map(|(id, c)| wants_of("desk", id, c));
        phone.hear(NetMsg::Response(read, Ok(page(desk.to_vec()))));
        phone.rest();
        let (code, message) = (ErrorCode::Internal, "disk full".to_owned());
        phone.hear(NetMsg::Response(
            read - 1,
            Err(ProtoError { code, message }),
        ));
        // Its chat is loaded again as well, for the card there.
        let asked = phone.asked().0;
        assert!(
            matches!(&asked[..], [Request::GetTimelinePage { thread_id, limit: PAGE, .. }] if thread_id.0 == "emu"),
            "{asked:?}"
        );
        // The next one is read by now: it stays as it is, and says so.
        let sheet = phone.sheet();
        assert_eq!((&*sheet.id, &*sheet.why, sheet.at), ("2", "", 2));
        assert!(sheet.live && sheet.failed.contains("emu"));
        assert!(sheet.failed.ends_with("disk full"));
        // The words are with the request they were for.
        core.next_ask(true);
        let sheet = phone.sheet();
        assert_eq!(sheet.failed, "");
        assert_eq!((&*sheet.id, &*sheet.why), ("1", "disk full"));
        assert!(!sheet.live, "it is loaded again first");
        phone.say("emu", &[("1", "adb install")]);
        assert_eq!(core.sheet_ask().unwrap().instead, "use the other one");
        phone.rest();
        core.answer("1".into(), Answer::Once);
        // The same with the connection. Then it turns out that it was answered after all.
        phone.asked();
        phone.hear(gone());
        let sheet = phone.sheet();
        assert_eq!(sheet.id, "2");
        assert!(!sheet.live && sheet.failed.contains("connection"));
        core.next_ask(true);
        let sheet = phone.sheet();
        assert_eq!(sheet.id, "1");
        assert!(!sheet.live && sheet.why.contains("connection"));
        phone.hear(NetMsg::Online(None, vec![]));
        let (asked, id) = phone.asked();
        assert_eq!(asked.last(), Some(&watch::open_asks(tid("emu"))));
        phone.hear(NetMsg::Response(id, Ok(page(vec![]))));
        assert_eq!(phone.sheet().over, "No longer needed");
    }

    /// The chat of "a" is open and works, with a helper, a command and the sub-thread "kid".
    fn busy() -> Phone {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let (_, last) = phone.asked();
        let runs = vec![bunshn_protocol::Run {
            id: 7,
            command: "npm run dev".into(),
            started_at: now_ms() - 61_000,
            ended_at: None,
            code: None,
            last_line: "ready\n".into(),
            action: None,
            setup: false,
        }];
        // Whatever else was asked for, it takes no list of commands.
        for id in 1..=last {
            phone.hear(NetMsg::Response(id, Ok(Response::Runs(runs.clone()))));
        }
        let kid = Thread {
            parent_id: Some(tid("a")),
            provider: Provider::Codex,
            origin: Some(ThreadOrigin::Agent),
            status: ThreadStatus::Working,
            ..thread("kid", "p", now_ms() - 5_000)
        };
        let step = |call: &str, name: &str, input: &str| {
            let mut e = log::tests::start(call, name, input);
            if let Event::ToolCallStarted { thread_id, .. } = &mut e {
                *thread_id = tid("a");
            }
            e
        };
        for e in [
            step("h", "Task", r#"{"description":"Find the largest files"}"#),
            step(
                "r",
                "mcp__bunshn__run_command",
                r#"{"command":"npm run dev"}"#,
            ),
            Event::ToolCallFinished {
                thread_id: tid("a"),
                call_id: "r".into(),
                ok: true,
                output_excerpt: "Command 7 runs, and goes on.".into(),
            },
            Event::ThreadCreated(kid),
        ] {
            phone.hear(NetMsg::Event(e));
        }
        phone.status(ThreadStatus::Working);
        phone
    }

    impl Phone {
        /// The working line: its words, and what works below.
        fn line(&self) -> Option<(String, String)> {
            let l = self.core.working_line()?;
            let below: Vec<_> = l.below.into_iter().map(|b| b.text).collect();
            let words = format!("{:?}: {} | {}", l.mark, l.lead, l.what);
            Some((words, below.join(", ")))
        }

        fn is_at(&self, words: &str, below: &str) {
            assert_eq!(self.line(), Some((words.to_owned(), below.to_owned())));
        }
    }

    #[test]
    fn a_working_line_stays_open_for_its_chat() {
        let phone = busy();
        let room = || phone.core.working_line().map(|l| l.room);
        phone.core.fold_work();
        phone.core.leave();
        phone.core.open("kid".into());
        assert_eq!(room(), Some(None), "nothing works below it");
        phone.core.leave();
        phone.core.open("a".into());
        assert!(matches!(room(), Some(Some(1..))));
    }

    #[test]
    fn the_room_of_workers_that_are_over_goes_with_the_last() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        let names = ["k1", "k2", "k3", "k4", "k5", "k6"];
        let stand =
            |names: &[&str], status| names.iter().for_each(|k| phone.hear(kid(k, "a", status)));
        let room = || phone.core.working_line().and_then(|l| l.room);
        use ThreadStatus::{Idle, Working};
        phone.core.fold_work();
        // The chat works on without them, or is idle itself: then it has no working line at all.
        for own in [Working, Idle] {
            phone.status(own);
            stand(&names, Working);
            assert_eq!(room(), Some(6));
            stand(&names[1..], Idle);
            assert_eq!(room(), Some(6), "nothing moves while one works");
            stand(&names, Idle);
            assert_eq!(room(), None);
            stand(&names[..1], Working);
            assert_eq!(room(), Some(1), "{own:?}");
        }
        // They end while the user is in another chat, or the phone in a pocket.
        for away in [true, false] {
            stand(&names, Working);
            assert_eq!(room(), Some(6));
            match away {
                true => phone.core.leave(),
                false => phone.core.reading(false),
            }
            stand(&names[1..], Idle);
            match away {
                true => phone.core.open("a".into()),
                false => phone.core.reading(true),
            }
            assert_eq!(room(), Some(1), "{away}");
        }
    }

    #[test]
    fn what_works_below_shares_a_frame_and_a_list() {
        let phone = busy();
        let rows = |all: Vec<Worker>| -> Vec<String> {
            let row = |w: Worker| format!("{} | {} | {} | {:?}", w.title, w.about, w.line, w.state);
            all.into_iter().map(row).collect()
        };
        let [helper, command, kid] = [
            "Find the largest files | Helper |  | Working",
            "npm run dev | Command | ready | Working",
            "kid | Sub-thread · Codex |  | Working",
        ];
        // One frame has them all.
        let blocks = phone.items().into_iter().filter_map(|i| match i {
            Item::Workers { rows } => Some(rows),
            _ => None,
        });
        let blocks: Vec<_> = blocks.map(rows).collect();
        assert_eq!(blocks, [[helper, command, kid]]);
        let list = || {
            let list = phone.core.work(0);
            let all = list.rows.iter().map(|r| r.worker.clone()).collect();
            (list.headline, list.going, rows(all))
        };
        let (headline, going, all) = list();
        assert_eq!((&*headline, going), ("3 at work", 3));
        assert_eq!(all, [kid, command, helper]);
        assert!(phone.core.step("h".into()).is_some());
        // The working line has the same, once it is opened; another chat's stays closed.
        let line = || phone.core.working_line().unwrap();
        let shown = || {
            (
                line().folds,
                line().room,
                rows(line().rows.into_iter().map(|r| r.worker).collect()),
            )
        };
        assert_eq!(shown(), (true, None, vec![]));
        phone.core.fold_work();
        assert_eq!(
            shown(),
            (
                true,
                Some(3),
                vec![kid.to_owned(), command.to_owned(), helper.to_owned()]
            )
        );
        phone.core.fold_work();
        assert_eq!(shown(), (true, None, vec![]));
        // What it lost touch with, it does not call running.
        phone.hear(gone());
        assert!(
            list()
                .2
                .contains(&"npm run dev | Command | Was running | Stopped".to_owned())
        );
    }

    #[test]
    fn the_line_says_what_the_open_chat_does() {
        let phone = busy();
        let all = "1 sub-thread, 1 helper, 1 command";
        phone.is_at("Waits: Waiting for | Find the largest files", all);
        let hear = |e| phone.hear(NetMsg::Event(e));
        let step = |call: &str, name: &str, input: &str| Event::ToolCallStarted {
            thread_id: tid("a"),
            call_id: call.into(),
            name: name.into(),
            input_summary: call.into(),
            input_json: input.into(),
        };
        hear(step("t", "Bash", r#"{"command":"cargo test"}"#));
        phone.is_at("Works: Running | cargo test", all);

        // A goal leads it with its round; only that round is kept.
        let round = |number, ended_at| bunshn_protocol::GoalRound {
            number,
            started_at: 1,
            ended_at,
            tokens: 0,
            reason: "2 tests fail".into(),
        };
        let goal = bunshn_protocol::Goal {
            thread_id: tid("a"),
            text: "all tests pass".into(),
            status: bunshn_protocol::GoalStatus::Working,
            cap: bunshn_protocol::GoalCap::default(),
            rounds: vec![round(1, Some(2)), round(2, None)],
            cents: 0,
            tokens: 0,
        };
        let of = goal.cap.rounds;
        hear(Event::GoalChanged {
            thread_id: tid("a"),
            goal: Some(goal),
        });
        phone.is_at(&format!("Works: Round 2 of {of} | Running cargo test"), all);
        hear(Event::GoalRound {
            thread_id: tid("a"),
            round: round(3, None),
            cents: 1,
            tokens: 1,
        });
        phone.is_at(&format!("Works: Round 3 of {of} | Running cargo test"), all);
        assert_eq!(
            lock(&phone.core.inner).state.goals[&tid("a")].rounds.len(),
            1
        );

        // A limit is before that, by this phone's clock, and what the user is asked before all.
        let at = now_ms() + 60_000;
        let stop = |stop| Event::LimitStopChanged {
            thread_id: tid("a"),
            stop,
        };
        hear(stop(Some(bunshn_protocol::LimitStop {
            thread_id: tid("a"),
            name: "5-hour".into(),
            resets_at: Some(at),
            resume_at: Some(at),
            held: true,
            tries: 0,
        })));
        let line = phone.line().unwrap().0;
        assert!(line.starts_with("Limit: 5-hour limit | goes on "), "{line}");
        hear(wants_of("a", "one", "make"));
        phone.status(ThreadStatus::NeedsYou);
        phone.is_at("NeedsYou: Needs you | Run command?", all);

        // Its own turn is over, but its sub-thread works on: that keeps the line, a command does not.
        hear(stop(None));
        phone.hear(ended("a"));
        phone.status(ThreadStatus::Idle);
        phone.is_at("Waits: 1 sub-thread at work | ", "1 command");
        let mut kid = thread("kid", "p", 5);
        kid.parent_id = Some(tid("a"));
        hear(Event::ThreadUpdated(kid));
        assert_eq!(phone.line(), None);
    }

    #[test]
    fn older_finished_ones_fold_but_none_that_waits_for_a_word() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        for n in 0..6 {
            let call = format!("h{n}");
            phone.hear(NetMsg::Event(Event::ToolCallStarted {
                thread_id: tid("a"),
                call_id: call.clone(),
                name: "Agent".into(),
                input_summary: call.clone(),
                input_json: String::new(),
            }));
            phone.hear(NetMsg::Event(Event::ToolCallFinished {
                thread_id: tid("a"),
                call_id: call,
                ok: n != 0,
                output_excerpt: "found".into(),
            }));
        }
        let folds: Vec<_> = phone.workers().into_iter().map(|w| w.folds).collect();
        assert_eq!(folds, [false, true, true, false, false, false]);
    }

    #[test]
    fn a_tapped_notification_opens_the_top_with_its_request() {
        let phone = deep();
        let core = &phone.core;
        core.open("b".into());
        phone.asked();
        core.open_ask("emu".into(), "1".into());
        assert_eq!(phone.chat().thread_id, "a");
        assert_eq!(phone.sheet().id, "1");
        let (asked, _) = phone.asked();
        assert!(asked.contains(&watch::open_asks(tid("emu"))));
        // The thread that asks opens over the one it is read in, however far down it is.
        core.open("emu".into());
        assert!(core.sheet().is_none());
        core.leave();
        assert_eq!(phone.chat().thread_id, "a");

        // The app has just been started: the computer sends its threads first.
        let threads = lock(&core.inner).state.threads.clone();
        let phone = Phone::new(vec![]);
        lock(&phone.core.inner).state = State::default();
        phone.core.open_ask("emu".into(), "1".into());
        assert!(phone.core.chat(Detail::ShowAll).is_none());
        let snapshot = Snapshot {
            projects: vec![project("p", "Shop")],
            threads,
            ..Default::default()
        };
        phone.hear(NetMsg::Online(Some(snapshot), vec![]));
        assert_eq!(phone.chat().thread_id, "a");
        assert_eq!(phone.sheet().id, "1");
    }

    /// The strip shows it, but nobody looks at the phone all the time.
    #[test]
    fn the_phone_is_heard_with_the_top_open() {
        let phone = deep();
        let core = &phone.core;
        let told = phone.told.4.lock().unwrap();
        assert!(told.iter().any(|a| a.thread_id == "emu" && a.needs_you));
        assert_eq!(core.reach("emu".into()), Reach::Strip);
        assert_eq!(core.reach("desk".into()), Reach::Strip);
        core.open("emu".into());
        assert_eq!(core.reach("emu".into()), Reach::Here);
        core.open("b".into());
        assert_eq!(core.reach("emu".into()), Reach::Notify);
    }

    /// It says where the thread is, and that changes nothing about what it may allow.
    #[test]
    fn an_alert_has_the_way_to_its_thread() {
        let phone = deep();
        let mut told = phone.told.4.lock().unwrap().clone();
        told.retain(|a| a.needs_you);
        let emu = told.iter().find(|a| a.thread_id == "emu").unwrap();
        assert_eq!((&*emu.path, &*emu.title), ("Shop › a › build", "emu"));
        let ask = |at: &str, name: &str| {
            let phone = Phone::new(vec![]);
            let mut t = thread(at, "p", 3);
            let mut up = thread("up", "p", 3);
            up.title = name.repeat(300);
            if at != "a" {
                phone.hear(NetMsg::Event(Event::ThreadCreated(up)));
                t.parent_id = Some(tid("up"));
                phone.hear(NetMsg::Event(Event::ThreadCreated(t.clone())));
            }
            phone.hear(NetMsg::Event(wants_of(at, "1", "rm -r build && make")));
            t.status = ThreadStatus::NeedsYou;
            phone.hear(NetMsg::Event(Event::ThreadUpdated(t)));
            let alert = phone.told.4.lock().unwrap().pop().unwrap();
            assert!(alert.path.chars().count() < 60, "{}", alert.path);
            alert.ask.unwrap()
        };
        assert_eq!(ask("a", ""), ask("far", "x"));
        assert!(ask("far", "x").allow);
    }

    #[test]
    fn settling_stops_what_works_in_it() {
        let phone = Phone::new(vec![]);
        let mut kid = thread("kid", "p", 1);
        kid.parent_id = Some(tid("a"));
        kid.status = ThreadStatus::Working;
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid)));
        assert_eq!(phone.core.still_working("a".into()), 1);
        while phone.requests.try_recv().is_ok() {}
        phone.core.settle("a".into(), true);
        let asked = std::iter::from_fn(|| phone.requests.try_recv().ok()).map(|(_, r)| r);
        let asked: Vec<_> = asked.collect();
        let settle = Request::SettleThread {
            thread_id: tid("a"),
            settled: true,
        };
        let stop = Request::Interrupt {
            thread_id: tid("kid"),
        };
        assert_eq!(asked, [settle, stop]);
    }

    /// Its own row is in the tool, so the main thread's says it.
    #[test]
    fn a_main_thread_says_that_one_below_it_failed() {
        let phone = Phone::new(vec![]);
        let mut kid = thread("kid", "p", 1);
        kid.parent_id = Some(tid("a"));
        phone.hear(NetMsg::Event(Event::ThreadCreated(kid.clone())));
        let failed = || {
            let rows = phone.core.threads(false, false, false).into_iter();
            let mut its = rows.filter_map(|i| match i {
                ListItem::Thread { id, failed, .. } if id == "a" => Some(failed),
                _ => None,
            });
            its.next().expect("the main thread is listed")
        };
        assert!(!failed());
        phone.hear(NetMsg::Event(Event::TurnCompleted {
            thread_id: tid("kid"),
            turn_id: TurnId("u".into()),
            ok: false,
            error: Some("no network".into()),
            usage: None,
        }));
        assert!(failed());
        kid.settled_at = Some(1);
        phone.hear(NetMsg::Event(Event::ThreadUpdated(kid)));
        assert!(!failed(), "put away");
    }

    #[test]
    fn a_settled_thread_that_asks_is_in_its_place() {
        let phone = Phone::new(vec![]);
        let listed = || {
            let rows = phone.core.threads(false, false, false).into_iter();
            let rows = rows.map(|i| match i {
                ListItem::Thread { id, .. } => id,
                other => format!("{other:?}"),
            });
            rows.collect::<Vec<_>>()
        };
        let mut b = thread("b", "p", 1);
        b.settled_at = Some(1);
        phone.hear(NetMsg::Event(Event::ThreadUpdated(b.clone())));
        assert_eq!(listed(), ["a", "Settled"]);
        b.status = ThreadStatus::NeedsYou;
        phone.hear(NetMsg::Event(Event::ThreadUpdated(b)));
        assert_eq!(listed(), ["a", "b"]);
    }

    #[test]
    fn another_computer_that_asks_is_named() {
        let (phone, [_, b]) = two();
        let core = &phone.core;
        let (net, _requests, _) = Net::queue();
        let watch = Watch::new(net, 7);
        lock(&core.inner).watches.insert(b.clone(), watch);
        core.rename_computer(b.clone(), "Laptop".into());
        assert_eq!(core.others_need(), "");
        let mut far = thread("far", "q", 1);
        far.status = ThreadStatus::NeedsYou;
        let all = Snapshot {
            projects: vec![project("q", "Far")],
            threads: vec![far],
            ..Default::default()
        };
        let hear = |msg| watch::on_watch(&core.inner, &core.listener, &core.dir, 7, &b, msg);
        hear(NetMsg::Online(Some(all), vec![]));
        assert_eq!(core.others_need(), "Laptop needs you");
    }
}
