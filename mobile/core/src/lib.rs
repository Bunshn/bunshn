//! The Bunshn phone app without its screens: pairing, the connection, and the state the
//! screens draw. Android (Kotlin) and iOS (Swift) call it through UniFFI. The UI asks for
//! what to show (`threads`, `chat`) whenever `Listener::changed` says it moved on.

uniffi::setup_scaffolding!();

mod diagram;
mod list;
mod model;
mod net;
mod scan;
mod unsent;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, Effort, EphemeralEvent, Event, MAX_TRANSCRIBE_SAMPLES, MessageTo,
    PAIR_CODE_PREFIX, Pairing, PlanStatus, ProtoError, Provider, Request, Response, ThreadId,
    ThreadStatus, Unsent, Workspace,
};
use list::ListRow;
use model::{Conn, Diagram, DiagramKind, Row, State};
use net::{Net, NetMsg};

const VOICE: &str = "bf_emma";
/// Messages asked for at a time.
const PAGE: u32 = 100;

/// Implemented by the app. Called from background threads.
#[uniffi::export(with_foreign)]
pub trait Listener: Send + Sync {
    /// Something `Core` shows has changed: read it again.
    fn changed(&self);
    /// A thread stopped and waits for the user (`needs_you`: for an approval; otherwise its
    /// turn ended). Worth a notification when the thread is not on screen.
    fn attention(&self, thread_id: String, title: String, needs_you: bool);
}

#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Link {
    Unpaired,
    Connecting,
    Online,
    Offline { why: String },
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
    /// Heads the threads of a project. `id` is for `Core::new_thread`.
    Project { id: String, name: String },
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
        /// How many threads it sits under, two at most.
        depth: u32,
        /// Sub-threads that are not listed, as none of them is busy.
        folded: u32,
    },
}

/// One item of the open thread.
#[derive(uniffi::Enum, Debug, Clone, PartialEq)]
pub enum Item {
    User {
        text: String,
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
    Tool {
        line: String,
        running: bool,
        failed: bool,
    },
    Approval {
        id: String,
        tool: String,
        summary: String,
    },
}

/// `key` stays with its item while others come in before and after it, so that they do not move
/// what is being read.
/// shortcut: a new connection numbers the items afresh, so what came in meanwhile moves the page;
/// use message ids once `MessageAppended` has them.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Shown {
    pub key: i64,
    pub item: Item,
}

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Chat {
    /// Tells chats apart, also those of threads that are still to be made.
    pub key: String,
    /// "" until the first message has made the thread.
    pub thread_id: String,
    pub title: String,
    /// Where a new thread goes and what it starts with; "" for one that exists.
    pub about: String,
    pub status: Status,
    /// Goes up when the message box gets a text that was not typed in it: read `Core::text`.
    pub refilled: u32,
    /// The first message here, when the server has earlier ones: `Core::earlier` gets them.
    pub first: Option<i64>,
    /// Oldest first, the reply still streaming included.
    pub items: Vec<Shown>,
    /// The last request that failed, "" if none.
    pub error: String,
    /// Subagents still running, each by what it was asked to do.
    pub agents: Vec<String>,
    /// The agent's plan while some of it is left.
    pub tasks: Vec<Task>,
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
    // The desktop's wording (`bunshn-desktop` `settings.rs`): keep the two the same.
    fn instruction(self, custom: &str) -> Option<String> {
        Some(match self {
            Polish::Verbatim => return None,
            Polish::Clean => "Clean up this dictated text: remove filler words, false starts \
                and repetitions, and fix punctuation, capitalisation and obvious mis-heard words. \
                Keep the speaker's wording, language and meaning; add nothing."
                .to_owned(),
            Polish::Prompt => "Turn this dictated request into a clear instruction for a \
                coding agent. Keep every requirement and detail the speaker gave, fix mis-heard \
                technical terms, and use short paragraphs or a list where it helps. Do not invent \
                requirements or answer the request."
                .to_owned(),
            Polish::Concise => "Rewrite this dictated text to be concise and direct, \
                keeping all of its meaning and the speaker's language."
                .to_owned(),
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
    Failed { why: String },
}

impl std::fmt::Display for CoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let CoreError::Failed { why } = self;
        f.write_str(why)
    }
}

fn failed(why: impl Into<String>) -> CoreError {
    CoreError::Failed { why: why.into() }
}

type Reply = Result<Response, ProtoError>;

/// What to do with a response when it arrives.
enum Pending {
    Timeline(ThreadId),
    /// The page before this message.
    Earlier(ThreadId, i64),
    Sent(Unsent),
    /// An `ask` waits for it.
    Reply(smol::channel::Sender<Reply>),
    Other,
}

#[derive(Default)]
struct Inner {
    state: State,
    net: Option<Net>,
    pending: HashMap<u64, Pending>,
    /// `save` will run within a second.
    saving: bool,
    pair_error: String,
    chat_error: String,
}

impl Inner {
    fn request(&mut self, req: Request, what: Pending) {
        if let Some(net) = &mut self.net {
            let id = net.send(req);
            self.pending.insert(id, what);
        }
    }

    fn open(&mut self, to: MessageTo) {
        self.state.show(to);
        self.chat_error.clear();
        self.load();
    }

    /// Get the newest messages of the open thread.
    fn load(&mut self) {
        if let Some(MessageTo::Thread(thread_id)) = self.state.open.clone() {
            let req = Request::GetTimelinePage {
                thread_id: thread_id.clone(),
                before: None,
                limit: PAGE,
            };
            self.request(req, Pending::Timeline(thread_id));
        }
    }

    /// Give the server every text it does not have yet.
    fn save(&mut self) {
        self.saving = false;
        if self.state.conn == Conn::Online {
            for req in self.state.unsaved() {
                self.request(req, Pending::Other);
            }
        }
    }

    /// The first message of a new thread, while it is on its way.
    fn starting(&self, to: &MessageTo) -> Option<&Unsent> {
        self.pending.values().find_map(|p| match p {
            Pending::Sent(u) if u.to == *to && !matches!(to, MessageTo::Thread(_)) => Some(u),
            _ => None,
        })
    }

    /// Send what is typed for a thread; the first message of a new one makes it. If that fails
    /// or the reply is lost, the text goes back into its box.
    fn send(&mut self, to: &MessageTo) {
        let mut u = self.state.typed(to);
        u.text = u.text.trim().to_owned();
        // While a new thread starts, its next message waits in the box.
        if u.text.is_empty() || self.state.conn != Conn::Online || self.starting(to).is_some() {
            return;
        }
        self.chat_error.clear();
        // The server keeps the text until it has the message, whatever happens in between.
        self.save();
        self.state.put(Unsent::nothing(to.clone()));
        self.state.saved.sending(to);
        let req = match (to, &u.setup) {
            (MessageTo::Thread(id), None) => Request::SendPrompt {
                thread_id: id.clone(),
                text: u.text.clone(),
            },
            _ => Request::StartThread(u.clone()),
        };
        self.request(req, Pending::Sent(u));
    }

    /// The server answered a message; `None` if the connection went first.
    fn sent(&mut self, u: Unsent, reply: Option<Reply>) {
        self.state.saved.sent(&u.to);
        match reply {
            Some(Ok(Response::Thread(t))) => {
                if self.state.started(u, t) {
                    self.load();
                }
            }
            Some(Ok(_)) => {}
            lost => {
                if let Some(Err(e)) = lost {
                    self.chat_error = e.message;
                }
                self.state.restore(u);
            }
        }
        // A text may have changed its box.
        self.save();
    }

    /// Put dictated words behind what is in a message box. With `send`, and nothing else in the
    /// box, send them at once.
    fn said(&mut self, to: &MessageTo, words: &str, send: bool) {
        if words.is_empty() {
            return;
        }
        let typed = self.state.typed(to).text;
        let alone = typed.trim().is_empty();
        self.state.put(Unsent {
            to: to.clone(),
            text: if alone {
                words.to_owned()
            } else {
                format!("{} {words}", typed.trim_end())
            },
            setup: self.state.setup(to),
        });
        if send && alone {
            self.send(to);
        }
        self.save();
    }

    /// Nothing asked so far will be answered.
    fn hang_up(&mut self) {
        let mut lost: Vec<_> = self.pending.drain().collect();
        // The newest first: each goes in front of what is in its box.
        lost.sort_by_key(|(id, _)| std::cmp::Reverse(*id));
        for (_, p) in lost {
            if let Pending::Sent(u) = p {
                self.sent(u, None);
            }
        }
    }
}

/// The app's one long-lived object.
#[derive(uniffi::Object)]
pub struct Core {
    inner: Arc<Mutex<Inner>>,
    listener: Arc<dyn Listener>,
    /// Where `pairing.json` is kept.
    dir: PathBuf,
}

fn lock(m: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    m.lock().unwrap_or_else(|e| e.into_inner())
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

impl Core {
    fn pairing_file(&self) -> PathBuf {
        self.dir.join("pairing.json")
    }

    fn connect(&self, pairing: Pairing) {
        let (inner, listener, file) = (
            self.inner.clone(),
            self.listener.clone(),
            self.pairing_file(),
        );
        let mut me = lock(&self.inner);
        me.state = State::default();
        me.pending.clear();
        me.net = Some(Net::start(pairing, move |msg| {
            on_net(&inner, &listener, &file, msg)
        }));
    }

    /// Speech to text on the server, then the rewrite `polish` asks for (one tool-less call to
    /// the thread's harness).
    async fn transcribe(
        &self,
        to: &MessageTo,
        pcm: Vec<u8>,
        polish: Polish,
        custom: &str,
    ) -> Result<String, CoreError> {
        let samples = pcm.as_chunks::<2>().0.iter();
        let samples: Vec<i16> = samples.map(|b| i16::from_le_bytes(*b)).collect();
        let mut said = Vec::new();
        for clip in clips(&samples) {
            said.push(self.hear(clip).await?.trim().to_owned());
        }
        said.retain(|s| !s.is_empty());
        let text = said.join(" ");
        let Some(instruction) = polish.instruction(custom).filter(|_| !text.is_empty()) else {
            return Ok(text);
        };
        let provider = lock(&self.inner).state.provider(to);
        let req = Request::PolishText {
            provider: provider.unwrap_or(Provider::ClaudeCode),
            model: None,
            // The user is waiting to send.
            effort: Some(Effort::Low),
            instruction,
            text: text.clone(),
        };
        // A failed rewrite keeps the transcript as heard.
        Ok(match self.ask(req).await {
            Ok(Response::Text(tidy)) if !tidy.trim().is_empty() => tidy,
            _ => text,
        })
    }

    /// The words of one clip. Without a connection it waits for one: what was said must not be
    /// lost to a weak signal.
    async fn hear(&self, clip: &[i16]) -> Result<String, CoreError> {
        loop {
            let answer = self.ask(Request::Transcribe { pcm: clip.to_vec() }).await;
            let away = {
                let me = lock(&self.inner);
                me.net.is_some() && me.state.conn != Conn::Online
            };
            match answer {
                Ok(Response::Text(text)) => return Ok(text),
                Ok(_) => return Err(failed("Unexpected answer")),
                Err(e) if !away => return Err(e),
                Err(_) => smol::Timer::after(Duration::from_secs(1)).await,
            };
        }
    }

    /// Send `req` and wait for its answer.
    async fn ask(&self, req: Request) -> Result<Response, CoreError> {
        let (tx, rx) = smol::channel::bounded(1);
        {
            let mut me = lock(&self.inner);
            if me.net.is_none() || me.state.conn != Conn::Online {
                return Err(failed("Not connected"));
            }
            me.request(req, Pending::Reply(tx));
        }
        // The sender is dropped when the connection goes.
        let reply = rx.recv().await.map_err(|_| failed("Connection lost"))?;
        reply.map_err(|e| failed(e.message))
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

fn save_pairing(file: &std::path::Path, p: &Pairing) -> std::io::Result<()> {
    std::fs::write(
        file,
        serde_json::to_string(p).map_err(std::io::Error::other)?,
    )
}

/// Apply what the network thread says, then tell the app.
fn on_net(
    inner: &Arc<Mutex<Inner>>,
    listener: &Arc<dyn Listener>,
    file: &std::path::Path,
    msg: NetMsg,
) {
    let mut attention = None;
    {
        let mut guard = lock(inner);
        let me = &mut *guard;
        match msg {
            NetMsg::Online(snapshot, unsent) => {
                me.state.conn = Conn::Online;
                if let Some(s) = snapshot {
                    me.state.apply_snapshot(s);
                }
                me.state.unsent_listed(unsent);
                me.save();
                // Streaming text is not replayed, so read the open thread again.
                me.load();
            }
            NetMsg::Offline(why) => {
                me.state.conn = Conn::Offline(why);
                me.hang_up();
            }
            NetMsg::Paired(pairing) => {
                if let Err(e) = save_pairing(file, &pairing) {
                    me.pair_error = format!("Could not save the pairing: {e}");
                }
            }
            NetMsg::PairFailed(why) => {
                me.net = None;
                me.pending.clear();
                me.pair_error = format!(
                    "That code did not work. A code lasts 5 minutes and works once: show a \
                     new one and scan again. ({why})"
                );
            }
            NetMsg::Event(e) => {
                if let Event::ThreadUpdated(t) = &e
                    && let Some(old) = me.state.thread(&t.id)
                    && old.status != t.status
                    && t.status != ThreadStatus::Working
                {
                    let needs_you = t.status == ThreadStatus::NeedsYou;
                    attention = Some((t.id.0.clone(), t.title.clone(), needs_you));
                }
                me.state.apply_event(e);
            }
            NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(u)) => {
                me.state.unsent_changed(u, false);
            }
            NetMsg::Ephemeral(e) => me.state.apply_ephemeral(e),
            NetMsg::Response(id, result) => {
                match (me.pending.remove(&id).unwrap_or(Pending::Other), result) {
                    (Pending::Reply(tx), result) => {
                        let _ = tx.try_send(result);
                    }
                    (Pending::Sent(u), result) => me.sent(u, Some(result)),
                    (
                        Pending::Timeline(thread),
                        Ok(Response::TimelinePage { timeline, more, .. }),
                    ) if me.state.is_open(&thread) => {
                        me.state.set_timeline(timeline, more);
                    }
                    (
                        Pending::Earlier(thread, before),
                        Ok(Response::TimelinePage { timeline, more, .. }),
                    ) if me.state.is_open(&thread) && me.state.earlier == Some(before) => {
                        me.state.prepend(timeline, more);
                    }
                    (_, Err(e)) => me.chat_error = e.message,
                    _ => {}
                }
            }
        }
        draw_new_diagrams(me, inner, listener);
    }
    listener.changed();
    if let Some((id, title, needs_you)) = attention {
        listener.attention(id, title, needs_you);
    }
}

/// Start a render thread for each diagram in the timeline that has no image yet.
fn draw_new_diagrams(me: &mut Inner, inner: &Arc<Mutex<Inner>>, listener: &Arc<dyn Listener>) {
    for row in &me.state.rows {
        let Row::Diagram { kind, src } = row else {
            continue;
        };
        if me.state.diagrams.contains_key(src) {
            continue;
        }
        me.state.diagrams.insert(src.clone(), Diagram::Pending);
        let (kind, src, inner, listener) = (*kind, src.clone(), inner.clone(), listener.clone());
        std::thread::spawn(move || {
            let image = match diagram::render(kind, &src) {
                Ok(png) => Diagram::Ready(png),
                Err(e) => Diagram::Failed(e),
            };
            // Only if the thread it belongs to is still open.
            if let Some(slot) = lock(&inner).state.diagrams.get_mut(&src) {
                *slot = image;
            }
            listener.changed();
        });
    }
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
        let saved = std::fs::read_to_string(core.pairing_file()).ok();
        if let Some(p) = saved.as_deref().and_then(|s| parse_pairing(s).ok()) {
            core.connect(p);
        }
        core
    }

    pub fn link(&self) -> Link {
        let me = lock(&self.inner);
        match (&me.net, &me.state.conn) {
            (None, _) => Link::Unpaired,
            (_, Conn::Connecting) => Link::Connecting,
            (_, Conn::Online) => Link::Online,
            (_, Conn::Offline(why)) => Link::Offline { why: why.clone() },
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
        let mut error = String::new();
        // A pairing code is not worth keeping: the token it is swapped for is saved when it
        // arrives (`NetMsg::Paired`).
        if !p.token.starts_with(PAIR_CODE_PREFIX)
            && let Err(e) = save_pairing(&self.pairing_file(), &p)
        {
            error = format!("Could not save the pairing: {e}");
        }
        self.connect(p);
        lock(&self.inner).pair_error = error;
        self.listener.changed();
        true
    }

    /// Forget the server.
    pub fn unpair(&self) {
        let _ = std::fs::remove_file(self.pairing_file());
        *lock(&self.inner) = Inner::default();
        self.listener.changed();
    }

    pub fn threads(&self, by_project: bool) -> Vec<ListItem> {
        let now = now_ms();
        let me = lock(&self.inner);
        let rows = me.state.list(by_project).into_iter().map(|row| match row {
            ListRow::Project(p) => ListItem::Project {
                id: p.id.0.clone(),
                name: p.name.clone(),
            },
            ListRow::Unsent(u) => ListItem::Unsent {
                key: key(&u.to),
                text: u.text.trim().lines().next().unwrap_or("").to_owned(),
            },
            ListRow::Thread {
                thread: t,
                depth,
                folded,
            } => ListItem::Thread {
                id: t.id.0.clone(),
                title: t.title.clone(),
                status: t.status.into(),
                age: list::age(t.updated_at, now),
                pinned: t.pinned_at.is_some(),
                depth: depth.min(2),
                folded,
            },
        });
        rows.collect()
    }

    /// Show a thread: `chat` is its timeline from now on.
    pub fn open(&self, thread_id: String) {
        lock(&self.inner).open(MessageTo::Thread(ThreadId(thread_id)));
        self.listener.changed();
    }

    /// Write a new thread in a project, or in the one last worked in, as it was left if it is
    /// written already. Its first message makes it. A project that keeps one main thread opens
    /// that.
    pub fn new_thread(&self, project_id: Option<String>) {
        let mut me = lock(&self.inner);
        let Some(p) = me.state.project_for_new(project_id.as_deref()) else {
            return;
        };
        let to = if p.single_thread {
            MessageTo::Thread(p.default_thread_id.clone())
        } else {
            MessageTo::New(p.id.clone())
        };
        me.open(to);
        drop(me);
        self.listener.changed();
    }

    /// Go on with a new thread that is written but not sent (`ListItem::Unsent`).
    pub fn open_unsent(&self, key: String) {
        if let Ok(to) = serde_json::from_str(&key) {
            lock(&self.inner).open(to);
            self.listener.changed();
        }
    }

    pub fn leave(&self) {
        let mut me = lock(&self.inner);
        me.state.open = None;
        me.save();
    }

    /// The open chat's message box has this text now.
    pub fn typed(&self, text: String) {
        let mut me = lock(&self.inner);
        let Some(to) = me.state.open.clone() else {
            return;
        };
        me.state.type_text(to, text);
        if !std::mem::replace(&mut me.saving, true) {
            let inner = self.inner.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(1));
                lock(&inner).save();
            });
        }
    }

    /// What is in the open chat's message box.
    pub fn text(&self) -> String {
        let me = lock(&self.inner);
        let to = me.state.open.as_ref();
        to.map_or(String::new(), |to| me.state.typed(to).text)
    }

    /// Give the server what is typed now, not in a second: the app may be about to stop.
    pub fn save(&self) {
        lock(&self.inner).save();
    }

    /// Get the messages before the first one shown.
    pub fn earlier(&self) {
        let mut me = lock(&self.inner);
        let asked = |p: &Pending| matches!(p, Pending::Earlier(..));
        if let (Some(MessageTo::Thread(id)), Some(before)) =
            (me.state.open.clone(), me.state.earlier)
            && !me.pending.values().any(asked)
        {
            let req = Request::GetTimelinePage {
                thread_id: id.clone(),
                before: Some(before),
                limit: PAGE,
            };
            me.request(req, Pending::Earlier(id, before));
        }
    }

    /// The open thread. Without `show_work`, tool calls and what the agent wrote before the
    /// last one of a turn are left out: each turn is the prompt and its answer.
    pub fn chat(&self, show_work: bool) -> Option<Chat> {
        let me = lock(&self.inner);
        let to = me.state.open.as_ref()?;
        let t = me.state.open_thread();
        if t.is_none() && matches!(to, MessageTo::Thread(_)) {
            return None;
        }
        let starting = me.starting(to);
        let status = match (t, starting) {
            (Some(t), _) => t.status.into(),
            (None, Some(_)) => Status::Working,
            (None, None) => Status::Idle,
        };
        let work = model::work(&me.state.rows);
        let items = me
            .state
            .rows
            .iter()
            .zip(&work)
            .map(|(row, work)| {
                if *work && !show_work {
                    return None;
                }
                Some(match row.clone() {
                    Row::User(text) => Item::User { text },
                    Row::Assistant(text) => match model::html(&text) {
                        Some(src) => Item::Html {
                            src: src.to_owned(),
                        },
                        None => {
                            let r = model::refs(&text);
                            Item::Assistant {
                                text: r.text,
                                images: r.images,
                                files: r.files,
                            }
                        }
                    },
                    Row::Diagram { src, .. } => Item::Diagram { src },
                    Row::Note(text) => Item::Note { text },
                    Row::Tool {
                        name, summary, ok, ..
                    } => Item::Tool {
                        line: model::tool_line(&name, &summary, Some(true)),
                        running: ok.is_none(),
                        failed: ok == Some(false),
                    },
                    Row::Approval { id, tool, summary } => Item::Approval {
                        id: id.0,
                        tool,
                        summary,
                    },
                })
            })
            .chain(starting.map(|u| {
                Some(Item::User {
                    text: u.text.clone(),
                })
            }))
            .chain(me.state.live_rows().into_iter().map(|text| {
                Some(Item::Assistant {
                    text,
                    images: Vec::new(),
                    files: Vec::new(),
                })
            }))
            .zip(-me.state.prepended..)
            .filter_map(|(item, key)| Some(Shown { key, item: item? }))
            .collect();
        Some(Chat {
            key: key(to),
            thread_id: t.map_or(String::new(), |t| t.id.0.clone()),
            title: me.state.title(to),
            about: me.state.about(to),
            status,
            refilled: me.state.refilled,
            first: me.state.earlier,
            items,
            error: me.chat_error.clone(),
            // A turn cut short leaves its calls unfinished: no subagent outlives the turn.
            agents: if status == Status::Idle {
                Vec::new()
            } else {
                me.state.subagents()
            },
            tasks: me
                .state
                .open_plan()
                .iter()
                .map(|e| Task {
                    text: e.content.clone(),
                    state: match e.status {
                        PlanStatus::Pending => TaskState::Pending,
                        PlanStatus::InProgress => TaskState::Active,
                        PlanStatus::Completed => TaskState::Done,
                    },
                })
                .collect(),
        })
    }

    /// The image of a diagram in the open thread.
    pub fn picture(&self, src: String) -> Picture {
        match lock(&self.inner).state.diagrams.get(&src) {
            Some(Diagram::Ready(png)) => Picture::Ready { png: png.clone() },
            Some(Diagram::Failed(why)) => Picture::Failed { why: why.clone() },
            _ => Picture::Pending,
        }
    }

    /// Send what is in the open chat's message box.
    pub fn send(&self) {
        let mut me = lock(&self.inner);
        if let Some(to) = me.state.open.clone() {
            me.send(&to);
        }
        drop(me);
        self.listener.changed();
    }

    /// Interrupt the open thread's turn.
    pub fn stop(&self) {
        let mut me = lock(&self.inner);
        if let Some(MessageTo::Thread(thread_id)) = me.state.open.clone() {
            me.request(Request::Interrupt { thread_id }, Pending::Other);
        }
    }

    pub fn answer(&self, approval_id: String, allow: bool) {
        let req = Request::AnswerApproval {
            approval_id: ApprovalId(approval_id),
            decision: if allow {
                ApprovalDecision::AllowOnce
            } else {
                ApprovalDecision::Deny
            },
            message: None,
        };
        lock(&self.inner).request(req, Pending::Other);
    }

    /// The open thread's last reply as plain text to read aloud, one `speak` call each.
    pub fn speakable(&self) -> Vec<String> {
        model::speakable(&lock(&self.inner).state.rows)
    }

    /// Write what was said into the open chat's message box, also if another chat is open by
    /// the time it is there. With `send`, and nothing else in the box, it is sent at once.
    /// `pcm`: mono 16 kHz 16-bit little-endian samples.
    pub async fn dictate(
        &self,
        pcm: Vec<u8>,
        polish: Polish,
        custom: String,
        send: bool,
    ) -> Result<(), CoreError> {
        let to = lock(&self.inner).state.open.clone();
        let to = to.ok_or_else(|| failed("No thread is open"))?;
        let said = self.transcribe(&to, pcm, polish, &custom).await?;
        lock(&self.inner).said(&to, said.trim(), send);
        self.listener.changed();
        Ok(())
    }

    /// An image on the server that a reply of the open thread points to, as PNG, JPEG, GIF,
    /// WebP or BMP bytes (an SVG file arrives drawn as PNG).
    pub async fn image(&self, path: String) -> Result<Vec<u8>, CoreError> {
        let thread_id = lock(&self.inner)
            .state
            .open_thread()
            .map(|t| t.id.clone())
            .ok_or_else(|| failed("No thread is open"))?;
        let path = model::relative(&path, "");
        let svg = path.to_ascii_lowercase().ends_with(".svg");
        let req = Request::ReadImage { thread_id, path };
        match self.ask(req).await? {
            Response::Image(bytes) if svg => {
                diagram::render(DiagramKind::Svg, &String::from_utf8_lossy(&bytes)).map_err(failed)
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
            let t = me
                .state
                .open_thread()
                .ok_or_else(|| failed("No thread is open"))?;
            let root = match &t.workspace {
                Workspace::Worktree { path, .. } => path.clone(),
                Workspace::Main => me
                    .state
                    .projects
                    .iter()
                    .find(|p| p.id == t.project_id)
                    .map_or(String::new(), |p| p.path.clone()),
            };
            (t.id.clone(), root)
        };
        let path = model::relative(&path, &root);
        match self.ask(Request::ReadFile { thread_id, path }).await? {
            Response::File(f) => match f.text {
                Some(text) => Ok(FileView {
                    path: f.path,
                    text,
                    truncated: f.truncated,
                }),
                None => Err(failed("Not a text file")),
            },
            _ => Err(failed("Unexpected answer")),
        }
    }

    /// Text to speech on the server.
    pub async fn speak(&self, text: String) -> Result<Audio, CoreError> {
        let voice = VOICE.to_owned();
        match self.ask(Request::Speak { text, voice }).await? {
            Response::Audio { rate, pcm } => Ok(Audio {
                rate,
                pcm: pcm.into_iter().flat_map(i16::to_le_bytes).collect(),
            }),
            _ => Err(failed("Unexpected answer")),
        }
    }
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
mod tests {
    use super::*;
    use crate::model::tests::{msg, project, thread, tid};
    use bunshn_protocol::{
        ErrorCode, PermissionMode, ProjectId, Role, Snapshot, ThreadSetup, Timeline,
    };

    #[test]
    fn a_bad_link_says_why_and_pairing_json_still_works() {
        let e = parse_pairing("bunshn://pair?addr=a:1&fp=ab12&token=pair-x").unwrap_err();
        assert!(e.to_string().contains("64 hex"), "{e}");
        let json = r#"{"addr":"a:1","cert_sha256":"ab","token":"t"}"#;
        assert_eq!(parse_pairing(json).unwrap().token, "t");
    }

    struct Quiet;

    impl Listener for Quiet {
        fn changed(&self) {}
        fn attention(&self, _: String, _: String, _: bool) {}
    }

    /// The app, with the test as its server.
    struct Phone {
        core: Core,
        requests: smol::channel::Receiver<(u64, Request)>,
    }

    impl Phone {
        /// Connected to a server with the project "p", its threads "a" and "b", and these unsent
        /// texts.
        fn new(unsent: Vec<Unsent>) -> Self {
            let core = Core {
                inner: Default::default(),
                listener: Arc::new(Quiet),
                dir: PathBuf::new(),
            };
            let (net, requests) = Net::queue();
            lock(&core.inner).net = Some(net);
            let phone = Phone { core, requests };
            let snapshot = Snapshot {
                projects: vec![project("p", "Shop")],
                threads: vec![thread("a", "p", 2), thread("b", "p", 1)],
                ..Default::default()
            };
            phone.hear(NetMsg::Online(Some(snapshot), unsent));
            phone
        }

        fn hear(&self, msg: NetMsg) {
            let core = &self.core;
            on_net(&core.inner, &core.listener, "".as_ref(), msg);
        }

        /// What it asked since the last look, and the id of the last one.
        fn asked(&self) -> (Vec<Request>, u64) {
            let all = std::iter::from_fn(|| self.requests.try_recv().ok());
            let (ids, requests): (Vec<u64>, _) = all.unzip();
            (requests, ids.last().copied().unwrap_or_default())
        }

        fn chat(&self) -> Chat {
            self.core.chat(true).unwrap()
        }

        fn items(&self) -> Vec<Item> {
            self.chat().items.into_iter().map(|i| i.item).collect()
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
        Item::User { text: text.into() }
    }

    fn gone() -> NetMsg {
        NetMsg::Offline("gone".into())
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
        };
        let phone = Phone::new(vec![begun("fix the")]);
        let core = &phone.core;
        let key = match &core.threads(false)[0] {
            ListItem::Unsent { key, text } if text == "fix the" => key.clone(),
            other => panic!("{other:?}"),
        };
        core.open_unsent(key.clone());
        let chat = phone.chat();
        assert_eq!((&chat.key, &*chat.thread_id), (&key, ""));
        assert_eq!(chat.about, "Shop · Codex · Plan · New worktree");
        assert_eq!(core.text(), "fix the");

        // Its first message makes it, as set up on the computer, and shows at once.
        let send = || {
            core.send();
            assert_eq!(core.text(), "");
            assert_eq!(phone.chat().status, Status::Working);
            assert_eq!(phone.items(), [user("fix the tests")]);
            phone.asked()
        };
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
        assert_eq!((&*chat.thread_id, &*chat.about), ("new", ""));
        assert_eq!(phone.items(), [user("fix the tests")]);
        assert_eq!(core.text(), "and the docs");
        let unsent = |i: &ListItem| matches!(i, ListItem::Unsent { .. });
        assert!(!core.threads(false).iter().any(unsent));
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
    fn words_spoken_without_a_connection_wait_for_one() {
        let phone = Phone::new(vec![]);
        let core = &phone.core;
        core.open("a".into());
        phone.asked();
        phone.hear(gone());
        let words = core.dictate(vec![0; 4], Polish::Verbatim, String::new(), false);
        let server = async {
            smol::Timer::after(Duration::from_millis(50)).await;
            assert!(phone.asked().0.is_empty());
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
                users_before: 0,
            })
        };
        let get = |before| Request::GetTimelinePage {
            thread_id: tid("a"),
            before,
            limit: PAGE,
        };
        phone.core.open("a".into());
        let (asked, id) = phone.asked();
        assert_eq!(asked, [get(None)]);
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
        assert_eq!(phone.chat().items, chat.items);
    }

    #[test]
    fn new_opens_the_main_thread_where_there_is_only_one() {
        let phone = Phone::new(vec![]);
        phone.core.new_thread(None);
        assert_eq!(phone.chat().title, "New thread");
        let mut one = project("p", "Shop");
        (one.single_thread, one.default_thread_id) = (true, tid("a"));
        phone.hear(NetMsg::Event(Event::ProjectUpdated(one)));
        phone.core.new_thread(Some("p".into()));
        assert_eq!(phone.chat().thread_id, "a");
    }
}
