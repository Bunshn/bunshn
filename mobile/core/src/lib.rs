//! The Bunshn phone app without its screens: pairing, the connection, and the state the
//! screens draw. Android (Kotlin) and iOS (Swift) call it through UniFFI. The UI asks for
//! what to show (`threads`, `chat`) whenever `Listener::changed` says it moved on.

uniffi::setup_scaffolding!();

mod diagram;
mod model;
mod net;
mod scan;

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard},
};

use bunshn_protocol::{
    ApprovalDecision, ApprovalId, Effort, Event, PAIR_CODE_PREFIX, Pairing, PlanStatus, ProtoError,
    Provider, Request, Response, ThreadId, ThreadStatus, Workspace,
};
use model::{Conn, Diagram, DiagramKind, ListRow, Row, State};
use net::{Net, NetMsg};

/// The title of a thread made on the phone, until its first prompt names it.
const NEW_TITLE: &str = "New thread";
const VOICE: &str = "bf_emma";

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
    /// `like`: a thread of the project, for `Core::new_thread`.
    Project { name: String, like: String },
    Thread {
        id: String,
        title: String,
        status: Status,
        /// Unix milliseconds.
        updated_at: i64,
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
    /// A Mermaid, PlantUML or SVG drawing; `Core::picture(src)` has its image.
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

#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Chat {
    pub thread_id: String,
    pub title: String,
    pub status: Status,
    pub items: Vec<Item>,
    /// The reply still streaming, as markdown paragraphs.
    pub live: Vec<String>,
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
    NewThread,
    /// An `ask` waits for it.
    Reply(smol::channel::Sender<Reply>),
    Other,
}

#[derive(Default)]
struct Inner {
    state: State,
    net: Option<Net>,
    pending: HashMap<u64, Pending>,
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

    fn open(&mut self, id: ThreadId) {
        self.state.open = Some(id.clone());
        self.state.rows.clear();
        self.state.diagrams.clear();
        self.state.plan.clear();
        self.state.live = None;
        self.chat_error.clear();
        let req = Request::GetTimeline {
            thread_id: id.clone(),
        };
        self.request(req, Pending::Timeline(id));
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
            NetMsg::Online(snapshot) => {
                me.state.conn = Conn::Online;
                if let Some(s) = snapshot {
                    me.state.apply_snapshot(s);
                }
                // Streaming text is not replayed, so read the open thread again.
                if let Some(id) = me.state.open.clone() {
                    let req = Request::GetTimeline {
                        thread_id: id.clone(),
                    };
                    me.request(req, Pending::Timeline(id));
                }
            }
            NetMsg::Offline(why) => {
                me.state.conn = Conn::Offline(why);
                me.pending.clear();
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
            NetMsg::Ephemeral(e) => me.state.apply_ephemeral(e),
            NetMsg::Response(id, result) => {
                match (me.pending.remove(&id).unwrap_or(Pending::Other), result) {
                    (Pending::Reply(tx), result) => {
                        let _ = tx.try_send(result);
                    }
                    (Pending::Timeline(thread), Ok(Response::Timeline(t)))
                        if me.state.open.as_ref() == Some(&thread) =>
                    {
                        me.state.set_timeline(t);
                    }
                    (Pending::NewThread, Ok(Response::Thread(t))) => {
                        let id = t.id.clone();
                        me.state.apply_event(Event::ThreadCreated(t));
                        me.open(id);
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

    pub fn threads(&self) -> Vec<ListItem> {
        let me = lock(&self.inner);
        let s = &me.state;
        let thread_at = |i: usize| match s.list.get(i) {
            Some(ListRow::Thread(t)) => s.threads[*t].id.0.clone(),
            _ => String::new(),
        };
        s.list
            .iter()
            .enumerate()
            .map(|(i, row)| match row {
                ListRow::Project(name) => ListItem::Project {
                    name: name.clone(),
                    like: thread_at(i + 1),
                },
                ListRow::Thread(t) => {
                    let t = &s.threads[*t];
                    ListItem::Thread {
                        id: t.id.0.clone(),
                        title: t.title.clone(),
                        status: t.status.into(),
                        updated_at: t.updated_at,
                    }
                }
            })
            .collect()
    }

    /// Show a thread: `chat` is its timeline from now on.
    pub fn open(&self, thread_id: String) {
        lock(&self.inner).open(ThreadId(thread_id));
        self.listener.changed();
    }

    pub fn leave(&self) {
        lock(&self.inner).state.open = None;
    }

    /// The open thread. Without `show_work`, tool calls and what the agent wrote before the
    /// last one of a turn are left out: each turn is the prompt and its answer.
    pub fn chat(&self, show_work: bool) -> Option<Chat> {
        let me = lock(&self.inner);
        let t = me.state.open_thread()?;
        let work = model::work(&me.state.rows);
        let items = me
            .state
            .rows
            .iter()
            .zip(&work)
            .filter(|(_, work)| show_work || !**work)
            .map(|(row, _)| match row.clone() {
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
            .collect();
        Some(Chat {
            thread_id: t.id.0.clone(),
            title: t.title.clone(),
            status: t.status.into(),
            items,
            live: me.state.live_rows(),
            error: me.chat_error.clone(),
            // A turn cut short leaves its calls unfinished: no subagent outlives the turn.
            agents: if t.status == ThreadStatus::Idle {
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

    /// Send a prompt to the open thread.
    pub fn send(&self, text: String) {
        let text = text.trim().to_owned();
        let mut me = lock(&self.inner);
        let Some(thread_id) = me.state.open.clone() else {
            return;
        };
        if text.is_empty() {
            return;
        }
        me.chat_error.clear();
        // A thread made with "New" takes its title from the first prompt, as on the desktop.
        if me.state.rows.is_empty() && me.state.open_thread().is_some_and(|t| t.title == NEW_TITLE)
        {
            let title = text.lines().next().unwrap_or("").chars().take(60).collect();
            let thread_id = thread_id.clone();
            me.request(Request::RenameThread { thread_id, title }, Pending::Other);
        }
        me.request(Request::SendPrompt { thread_id, text }, Pending::Other);
    }

    /// Interrupt the open thread's turn.
    pub fn stop(&self) {
        let mut me = lock(&self.inner);
        if let Some(thread_id) = me.state.open.clone() {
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

    /// Make a thread in the project of thread `like`, with its harness and model, and open it.
    pub fn new_thread(&self, like: String) {
        let mut me = lock(&self.inner);
        let Some(t) = me.state.thread(&ThreadId(like)) else {
            return;
        };
        let req = Request::CreateThread {
            project_id: t.project_id.clone(),
            title: NEW_TITLE.to_owned(),
            provider: t.provider,
            model: t.model.clone(),
            permission_mode: t.permission_mode,
        };
        me.request(req, Pending::NewThread);
    }

    /// The open thread's last reply as plain text to read aloud, one `speak` call each.
    pub fn speakable(&self) -> Vec<String> {
        model::speakable(&lock(&self.inner).state.rows)
    }

    /// Speech to text on the server, then the rewrite `polish` asks for (one tool-less call
    /// to the open thread's harness). `pcm`: mono 16 kHz 16-bit little-endian samples.
    pub async fn transcribe(
        &self,
        pcm: Vec<u8>,
        polish: Polish,
        custom: String,
    ) -> Result<String, CoreError> {
        let pcm = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| i16::from_le_bytes(*b))
            .take(bunshn_protocol::MAX_TRANSCRIBE_SAMPLES)
            .collect();
        let Response::Text(text) = self.ask(Request::Transcribe { pcm }).await? else {
            return Err(failed("Unexpected answer"));
        };
        let Some(instruction) = polish
            .instruction(&custom)
            .filter(|_| !text.trim().is_empty())
        else {
            return Ok(text);
        };
        let provider = lock(&self.inner)
            .state
            .open_thread()
            .map_or(Provider::ClaudeCode, |t| t.provider);
        let req = Request::PolishText {
            provider,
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

    /// An image on the server that a reply of the open thread points to, as PNG, JPEG, GIF,
    /// WebP or BMP bytes (an SVG file arrives drawn as PNG).
    pub async fn image(&self, path: String) -> Result<Vec<u8>, CoreError> {
        let thread_id = lock(&self.inner)
            .state
            .open
            .clone()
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

/// A palette of the Bunshn brand (github.com/Bunshn/brand) as role to 0xRRGGBB, plus "brand",
/// the brand orange. `neutral`: the zinc greys, otherwise Catppuccin.
#[uniffi::export]
pub fn brand_palette(neutral: bool, dark: bool) -> HashMap<String, u32> {
    use bunshn_brand::{BRAND, LATTE, MOCHA, NEUTRAL_DARK, NEUTRAL_LIGHT};
    let roles = match (neutral, dark) {
        (false, false) => LATTE,
        (false, true) => MOCHA,
        (true, false) => NEUTRAL_LIGHT,
        (true, true) => NEUTRAL_DARK,
    };
    let brand = if dark { BRAND.1 } else { BRAND.0 };
    roles
        .iter()
        .map(|(role, colour)| (role.to_string(), *colour))
        .chain([("brand".to_owned(), brand)])
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_bad_link_says_why_and_pairing_json_still_works() {
        let e = super::parse_pairing("bunshn://pair?addr=a:1&fp=ab12&token=pair-x").unwrap_err();
        assert!(e.to_string().contains("64 hex"), "{e}");
        let json = r#"{"addr":"a:1","cert_sha256":"ab","token":"t"}"#;
        assert_eq!(super::parse_pairing(json).unwrap().token, "t");
    }
}
