//! Chats kept on this phone, to be read without the computer: for each computer the list of its
//! threads, with how far the phone had followed its log, and a file of text for each chat. A
//! cache: what does not fit is thrown away, and what the computer says always wins. Texts that
//! were typed here and not sent are not part of it (`bunshn_client::here`).

use std::{
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

use bunshn_client::workers::Load;
use bunshn_protocol::{
    Automation, Event, Goal, LimitStop, PROTOCOL_VERSION, Project, QueuedPrompt, Request, Response,
    Role, STEERED, ScratchPage, Thread, ThreadId, ThreadStatus, Timeline, ToolCall, TurnInfo,
    Unsent,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::computers::write_whole;
use crate::log::{Log, Numbers, Place};
use crate::model::State;
use crate::places::kept_output;
use crate::{Core, Inner, Link, Listener, PAGE, Pending, attach, draw_new_diagrams, lock, now_ms};

/// Goes up when these files change their shape. A new protocol may change it too.
const FORMAT: (u32, u32) = (2, PROTOCOL_VERSION);
const LIST: &str = "list.json";
/// Its presence says that no chats are to be kept.
const OFF: &str = "no-chats";
const DAY: i64 = 24 * 60 * 60 * 1000;
/// How long a chat is kept after it was last up to date.
const AGE: i64 = 14 * DAY;
/// Bytes of one computer's list, and of all its chats: 20 MB together.
const LIST_MOST: usize = 4_000_000;
const CHATS_MOST: usize = 16_000_000;
/// Bytes of one chat: a longer one would push out all the others.
const CHAT_MOST: usize = 4_000_000;
/// Characters of one input of a step.
const INPUT: usize = 1000;
/// Seconds until the list is written after a change, and until a chat is fetched whose turn has
/// ended: what the turn changed comes a moment later.
const LIST_WAIT: u64 = 60;
const CHAT_WAIT: u64 = 3;
/// Seconds between two chats that are only fetched to be there without the computer.
const MORE_WAIT: u64 = 1;
/// Bytes that stay free of `CHATS_MOST` then: they are not to push out what was read since.
const MORE_ROOM: usize = 500_000;

/// The last page of a thread, text only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Page {
    timeline: Timeline,
    more: bool,
    users_before: u32,
    turns: Vec<TurnInfo>,
    /// Of the steps, by call: their changes and output are not kept.
    #[serde(default)]
    numbers: HashMap<String, Numbers>,
    /// The last reply only (`Load::Reply`).
    #[serde(default)]
    brief: bool,
}

impl Page {
    pub fn new(timeline: &Timeline, more: bool, users_before: u32) -> Self {
        let numbered = |c: &ToolCall| Some((c.call_id.clone(), Numbers::of(c)?));
        let numbers = timeline.tool_calls.iter().filter_map(numbered).collect();
        let mut timeline = timeline.clone();
        for c in &mut timeline.tool_calls {
            // What starting a sub-thread returned is its id: its card stands for the step.
            // So do the numbers of a page and of a command.
            if bunshn_client::words::own_tool(&c.name) != Some("spawn_thread") {
                let output = c.output_excerpt.take();
                c.output_excerpt = output.and_then(|out| kept_output(&c.name, &c.input_json, &out));
            }
            c.input_json = short(&c.input_json);
        }
        for a in &mut timeline.approvals {
            a.input_json = short(&a.input_json);
        }
        Page {
            timeline,
            more,
            users_before,
            turns: Vec::new(),
            numbers,
            brief: false,
        }
    }

    pub fn brief(self) -> Self {
        Page {
            brief: true,
            ..self
        }
    }

    /// The last reply of it, for a card: the rest stays on the disk. All, if that is not enough.
    fn cut(mut self) -> Self {
        let t = &mut self.timeline;
        if self.brief || !Load::Reply.is_enough(t) {
            return self;
        }
        let gone = t.messages.drain(..t.messages.len() - 1);
        let begins = |m: &bunshn_protocol::Message| {
            m.role == Role::User && m.message_id.as_deref() != Some(STEERED)
        };
        for m in gone {
            self.more = true;
            self.users_before += u32::from(begins(&m));
        }
        let last = t.messages[0].id;
        t.tool_calls.retain(|c| c.after_message_id == last);
        self.brief()
    }

    /// Its last message, and how many steps came after that. Of a thread that rests, two pages
    /// that end the same are as new.
    fn end(&self) -> (i64, usize) {
        let last = self.timeline.messages.last().map_or(0, |m| m.id);
        let calls = self.timeline.tool_calls.iter();
        (last, calls.filter(|c| c.after_message_id == last).count())
    }

    pub fn open(self, log: &mut Log, at: &Place) {
        log.load(self.timeline, self.more, self.users_before, at);
        log.number(&self.numbers);
        log.turns(&self.turns);
        log.keep();
        (log.brief, log.short) = (self.brief, self.brief);
    }
}

/// The input of a step without the changes to files that it holds, and without long texts.
pub fn short(json: &str) -> String {
    fn cut(v: &mut Value) {
        const CHANGE: [&str; 8] = [
            "content",
            "old_string",
            "new_string",
            // OpenCode's.
            "oldString",
            "newString",
            "new_source",
            "patch",
            "diff",
        ];
        match v {
            Value::String(s) if s.chars().count() > INPUT => {
                *s = s.chars().take(INPUT).chain(['…']).collect();
            }
            Value::Array(all) => all.iter_mut().for_each(cut),
            Value::Object(all) => {
                // `"diff": true` is no change: `show` is asked for one with it.
                all.retain(|name, v| v.is_boolean() || !CHANGE.contains(&&**name));
                all.values_mut().for_each(cut);
            }
            _ => {}
        }
    }
    match serde_json::from_str(json) {
        Ok(mut v) => {
            cut(&mut v);
            v.to_string()
        }
        Err(_) => String::new(),
    }
}

/// What the list says of a kept chat.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Entry {
    /// Something has happened in it since. It was up to date `at`, one that is not stale is
    /// as the list is.
    stale: bool,
    at: i64,
    /// When the user last opened it, or it was first kept.
    read: i64,
    size: usize,
    /// Its last reply only.
    #[serde(default)]
    brief: bool,
    /// `Page::end`.
    #[serde(default)]
    end: (i64, usize),
}

/// `list.json`.
#[derive(Serialize, Deserialize)]
struct List {
    format: (u32, u32),
    /// The last event of the computer's log that is in here.
    heard: u64,
    /// When all this was so, Unix milliseconds.
    at: i64,
    projects: Vec<Project>,
    threads: Vec<Thread>,
    queued: Vec<QueuedPrompt>,
    automations: Vec<Automation>,
    #[serde(default)]
    goals: Vec<Goal>,
    #[serde(default)]
    limited: Vec<LimitStop>,
    /// The texts in the message boxes that the computer has too.
    unsent: Vec<Unsent>,
    chats: HashMap<ThreadId, Entry>,
    /// The scratchpads, by the thread at the top. Never up to date for certain: `stale`.
    #[serde(default)]
    pads: HashMap<ThreadId, Entry>,
}

impl List {
    /// `None`, and all of the computer is deleted, if it is too old or cannot be read.
    fn read(dir: &Path, now: i64) -> Option<Self> {
        let list = fs::read(dir.join(LIST)).ok();
        let list = list.and_then(|json| serde_json::from_slice::<Self>(&json).ok());
        let list = list.filter(|l| l.format == FORMAT && now - l.at <= AGE);
        if list.is_none() {
            let _ = fs::remove_dir_all(dir);
        }
        list
    }

    fn write(&self, dir: &Path) {
        match serde_json::to_vec(self) {
            Ok(json) if json.len() <= LIST_MOST => put(&dir.join(LIST), &json),
            _ => {}
        }
    }
}

/// The projects and threads that are kept of a computer, to find their titles.
pub fn titles(dir: &Path, computer: &str) -> Option<(Vec<Project>, Vec<Thread>)> {
    if dir.join(OFF).exists() {
        return None;
    }
    let list = fs::read(home(dir, computer).join(LIST)).ok()?;
    let list = serde_json::from_slice::<List>(&list).ok()?;
    let fresh = list.format == FORMAT && now_ms() - list.at <= AGE;
    fresh.then_some((list.projects, list.threads))
}

/// Without its file a chat is not kept, which costs no more than loading it again.
fn put(file: &Path, bytes: &[u8]) {
    if let Some(dir) = file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = write_whole(file, bytes);
}

fn chat_file(dir: &Path, id: &ThreadId) -> Option<PathBuf> {
    file(dir, 't', id)
}

fn pad_file(dir: &Path, id: &ThreadId) -> Option<PathBuf> {
    file(dir, 's', id)
}

/// The ids of threads come from the computer: not every one is a file name.
fn file(dir: &Path, kind: char, id: &ThreadId) -> Option<PathBuf> {
    let safe = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    let fits = (1..=100).contains(&id.0.len()) && id.0.bytes().all(safe);
    // Never the name of `LIST`.
    fits.then(|| dir.join(format!("{kind}-{}.json", id.0)))
}

/// The names of the files that a list knows.
fn chat_files(
    chats: &HashMap<ThreadId, Entry>,
    pads: &HashMap<ThreadId, Entry>,
) -> HashSet<PathBuf> {
    let files = chats.keys().filter_map(|id| chat_file(Path::new(""), id));
    let pads = pads.keys().filter_map(|id| pad_file(Path::new(""), id));
    files.chain(pads).collect()
}

/// Delete what the list does not name: a chat is written at once and the list only later, so the app
/// may have ended in between.
fn drop_orphans(home: &Path, named: &HashSet<PathBuf>) {
    for file in fs::read_dir(home).into_iter().flatten().flatten() {
        let name = PathBuf::from(file.file_name());
        if name != Path::new(LIST) && !named.contains(&name) {
            let _ = fs::remove_file(file.path());
        }
    }
}

fn root(dir: &Path) -> PathBuf {
    dir.join("chats")
}

/// Where the chats of a computer are. Its id is not trusted to be a safe name.
fn home(dir: &Path, computer: &str) -> PathBuf {
    let safe = computer.chars().filter(char::is_ascii_alphanumeric);
    root(dir).join(safe.collect::<String>())
}

/// Does what it is given on a thread of its own, in order: the storage of a phone can be slow.
#[derive(Default)]
struct Disk(Option<mpsc::Sender<Box<dyn FnOnce() + Send>>>);

impl Disk {
    fn run(&mut self, job: impl FnOnce() + Send + 'static) {
        let jobs = self.0.get_or_insert_with(|| {
            let (tx, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
            std::thread::spawn(move || rx.into_iter().for_each(|job| job()));
            tx
        });
        let _ = jobs.send(Box::new(job));
    }
}

/// What comes back from a thread of its own.
pub enum Back {
    Read(ThreadId, Option<Box<Page>>),
    ReadPad(ThreadId, Option<Vec<ScratchPage>>, i64),
    /// Fetch the chats that are due.
    Fetch,
    /// Write the list.
    Write,
}

type Post = Arc<dyn Fn(Back) + Send + Sync>;

/// The chats kept of the computer in use.
#[derive(Default)]
pub struct Kept {
    /// The app's folder; empty until `open`.
    dir: PathBuf,
    computer: String,
    off: bool,
    disk: Disk,
    post: Option<Post>,
    chats: HashMap<ThreadId, Entry>,
    pads: HashMap<ThreadId, Entry>,
    /// The last event that each thread had, of those heard since the app began.
    touched: HashMap<ThreadId, u64>,
    /// Being read from the disk.
    reading: HashSet<ThreadId>,
    reading_pads: HashSet<ThreadId>,
    /// To be fetched, and whether it is time.
    due: Vec<ThreadId>,
    now: bool,
    /// Those of which only the last reply is kept, or nothing new: to be fetched when there is
    /// time and it costs nothing.
    more: HashSet<ThreadId>,
    /// A timer runs until they are fetched, or the list is written.
    fetching: bool,
    writing: bool,
    /// The last event that was heard.
    pub heard: u64,
    /// When the phone was last up to date, Unix milliseconds; 0 if it never was.
    pub at: i64,
    /// The events that were missed are still coming in.
    pub catching: bool,
    /// What the threads were at when the list was written: until the computer is back, nobody
    /// knows what they are at.
    was: Vec<(ThreadId, ThreadStatus)>,
    /// Cleared, and nothing new was heard since.
    blank: bool,
    /// There is a file with what was written on scratchpads and not saved.
    typed: bool,
    /// How often in a row the computer said that it does not know this phone.
    refused: u32,
    /// When all that is kept was last looked through.
    swept: i64,
}

impl Kept {
    /// The computer is left.
    pub fn close(&mut self) {
        *self = Kept {
            disk: std::mem::take(&mut self.disk),
            ..Default::default()
        };
    }

    fn home(&self) -> PathBuf {
        home(&self.dir, &self.computer)
    }

    /// Whether to keep what comes.
    fn keeps(&self) -> bool {
        !self.off && self.post.is_some()
    }

    fn drop_chat(&mut self, id: &ThreadId) {
        if self.chats.remove(id).is_some()
            && let Some(file) = chat_file(&self.home(), id)
        {
            self.disk.run(move || _ = fs::remove_file(file));
        }
    }

    fn drop_pad(&mut self, id: &ThreadId) {
        if self.pads.remove(id).is_some()
            && let Some(file) = pad_file(&self.home(), id)
        {
            self.disk.run(move || _ = fs::remove_file(file));
        }
    }

    /// The oldest go, and beyond the limit those that were not read for longest.
    fn prune(&mut self, now: i64) {
        let old = |e: &Entry| e.stale && now - e.at > AGE;
        let chats = self.chats.iter().map(|(id, e)| (false, id, e));
        let all = chats.chain(self.pads.iter().map(|(id, e)| (true, id, e)));
        let (gone, mut left): (Vec<_>, Vec<_>) = all.partition(|(.., e)| old(e));
        left.sort_by_key(|(.., e)| std::cmp::Reverse(e.read));
        let mut size = 0;
        left.retain(|(.., e)| {
            size += e.size;
            size > CHATS_MOST
        });
        let gone = gone.into_iter().chain(left);
        let gone: Vec<_> = gone.map(|(pad, id, _)| (pad, id.clone())).collect();
        for (pad, id) in gone {
            match pad {
                true => self.drop_pad(&id),
                false => self.drop_chat(&id),
            }
        }
    }

    /// The pages of a scratchpad, or `None` when those that are kept are still right.
    fn put_pad(&mut self, id: ThreadId, pages: Option<Vec<ScratchPage>>) {
        let Some(file) = pad_file(&self.home(), &id).filter(|_| self.keeps()) else {
            return;
        };
        let now = now_ms();
        let Some(pages) = pages else {
            if let Some(e) = self.pads.get_mut(&id) {
                e.at = now;
            }
            return;
        };
        let json = serde_json::to_vec(&pages).unwrap_or_default();
        if pages.is_empty() || json.is_empty() || json.len() > CHAT_MOST {
            return self.drop_pad(&id);
        }
        let entry = Entry {
            stale: true,
            at: now,
            read: now,
            size: json.len(),
            brief: false,
            end: (0, 0),
        };
        self.pads.insert(id, entry);
        self.disk.run(move || put(&file, &json));
        self.prune(now);
    }

    /// Something happened in a thread.
    fn touch(&mut self, id: &ThreadId) {
        self.touched.insert(id.clone(), self.heard);
        let at = if self.catching { self.at } else { now_ms() };
        if let Some(e) = self.chats.get_mut(id).filter(|e| !e.stale) {
            (e.stale, e.at) = (true, at);
        }
    }

    /// A page that was asked for when `heard` was the last event.
    fn put(&mut self, id: ThreadId, heard: u64, page: &Page) {
        let stale = self.touched.get(&id).is_some_and(|t| *t > heard);
        // An older page of it still says more, to be read without the computer.
        if let Some(e) = self.chats.get_mut(&id).filter(|e| page.brief && !e.brief) {
            if e.end == page.end() && e.end.0 > 0 {
                (e.stale, e.at) = (stale, now_ms());
                self.write_soon();
            }
            return;
        }
        let Some(file) = chat_file(&self.home(), &id).filter(|_| self.keeps()) else {
            return;
        };
        let Ok(json) = serde_json::to_vec(page) else {
            return;
        };
        if json.len() > CHAT_MOST {
            return self.drop_chat(&id);
        }
        let now = now_ms();
        let entry = Entry {
            stale,
            at: now,
            read: self.chats.get(&id).map_or(now, |e| e.read),
            size: json.len(),
            brief: page.brief,
            end: page.end(),
        };
        self.chats.insert(id, entry);
        self.blank = false;
        self.disk.run(move || put(&file, &json));
        self.prune(now);
        self.write_soon();
    }

    /// Runs `what` after so many seconds.
    fn later(&self, secs: u64, what: Back) {
        if let Some(post) = self.post.clone() {
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(secs));
                post(what);
            });
        }
    }

    pub fn write_soon(&mut self) {
        if self.keeps() && !std::mem::replace(&mut self.writing, true) {
            self.later(LIST_WAIT, Back::Write);
        }
    }

    /// Forget all that is kept, of this computer or of every one.
    fn clear(&mut self, all: bool) {
        let gone = if all { root(&self.dir) } else { self.home() };
        self.disk.run(move || _ = fs::remove_dir_all(gone));
        self.chats.clear();
        self.pads.clear();
        self.due.clear();
        self.more.clear();
        self.blank = true;
    }

    /// Delete what is too old of the computers that are not in use, and all of those that are not
    /// in `paired`.
    fn sweep(&mut self, paired: Vec<String>) {
        let now = now_ms();
        self.swept = now;
        let (dir, mine) = (self.dir.clone(), self.home());
        let paired: Vec<_> = paired.iter().map(|id| home(&dir, id)).collect();
        let off = self.off;
        self.disk.run(move || {
            if off {
                // Also if that did not work when it was switched off.
                let _ = fs::remove_dir_all(root(&dir));
            }
            for home in fs::read_dir(root(&dir)).into_iter().flatten().flatten() {
                let home = home.path();
                if home == mine {
                    continue;
                }
                if !paired.contains(&home) {
                    let _ = fs::remove_dir_all(home);
                } else if let Some(mut list) = List::read(&home, now) {
                    let old = |e: &Entry| e.stale && now - e.at > AGE;
                    let gone: Vec<_> = list.chats.extract_if(|_, e| old(e)).collect();
                    let pads: Vec<_> = list.pads.extract_if(|_, e| old(e)).collect();
                    let files = gone.iter().filter_map(|(id, _)| chat_file(&home, id));
                    let more = pads.iter().filter_map(|(id, _)| pad_file(&home, id));
                    for file in files.chain(more) {
                        let _ = fs::remove_file(file);
                    }
                    if !gone.is_empty() || !pads.is_empty() {
                        list.write(&home);
                    }
                    drop_orphans(&home, &chat_files(&list.chats, &list.pads));
                }
            }
        });
    }
}

/// The thread that an event changes the chat of.
fn changes(e: &Event) -> Option<&ThreadId> {
    match e {
        Event::TurnCheckpointed { thread_id, .. }
        | Event::ThreadRewound { thread_id, .. }
        | Event::FilesReverted { thread_id, .. }
        | Event::HandedOver { thread_id, .. } => Some(thread_id),
        e => crate::log::of(e),
    }
}

/// Take up what is kept of the computer that `me` is for, before its connection begins. Its list
/// is on screen at once.
pub fn open(inner: &Arc<Mutex<Inner>>, listener: &Arc<dyn Listener>, dir: &Path, me: &mut Inner) {
    let now = now_ms();
    let post = {
        let (inner, listener, conn) = (Arc::downgrade(inner), listener.clone(), me.conn);
        move |what| {
            if let Some(inner) = inner.upgrade() {
                back(&inner, &listener, conn, what);
            }
        }
    };
    me.kept.close();
    me.kept.dir = dir.to_owned();
    me.kept.computer.clone_from(&me.computer);
    me.kept.off = dir.join(OFF).exists();
    me.kept.post = Some(Arc::new(post));
    let paired = me.computers.list.iter().map(|c| crate::id_of(&c.pairing));
    let paired = paired.collect();
    me.kept.sweep(paired);
    me.reader = crate::aloud::Reader::open(dir);
    // Also if chats are not kept: this is nowhere else.
    let typed = fs::read(attach::store(dir, &me.computer).join(attach::PADS)).ok();
    if let Some(json) = typed {
        me.kept.typed = true;
        let typed = serde_json::from_slice(&json).unwrap_or_default();
        me.state.pads.take_typed(typed);
    }
    if me.kept.off {
        return;
    }
    let Some(list) = List::read(&me.kept.home(), now) else {
        return;
    };
    (me.kept.heard, me.kept.at) = (list.heard, list.at);
    (me.kept.chats, me.kept.pads) = (list.chats, list.pads);
    me.kept.prune(now);
    let (home, named) = (me.kept.home(), chat_files(&me.kept.chats, &me.kept.pads));
    me.kept.disk.run(move || drop_orphans(&home, &named));
    let state = &mut me.state;
    (state.projects, state.threads) = (list.projects, list.threads);
    state.queued = list.queued;
    state.automations = list.automations;
    for g in list.goals {
        state.goal_is(&g.thread_id.clone(), Some(g));
    }
    for l in list.limited {
        state.limit_is(&l.thread_id.clone(), Some(l));
    }
    for u in list.unsent {
        state.unsent_changed(u, true);
    }
    for t in &mut state.threads {
        let was = std::mem::replace(&mut t.status, ThreadStatus::Idle);
        if was != ThreadStatus::Idle {
            me.kept.was.push((t.id.clone(), was));
        }
    }
}

pub fn back(inner: &Arc<Mutex<Inner>>, listener: &Arc<dyn Listener>, conn: u64, what: Back) {
    let free = matches!(what, Back::Fetch) && listener.unmetered();
    let mut guard = lock(inner);
    let me = &mut *guard;
    if me.conn != conn {
        return;
    }
    match what {
        Back::Read(id, page) => {
            me.kept_read(id, page);
            me.see_places();
            draw_new_diagrams(me, inner, listener);
            drop(guard);
            listener.changed();
        }
        Back::ReadPad(top, pages, at) => {
            me.kept.reading_pads.remove(&top);
            match pages {
                Some(pages) => me.state.pads.read(&top, pages, at),
                None => {
                    me.kept.drop_pad(&top);
                    me.state.pads.only_typed(&top, me.kept.at);
                }
            }
            drop(guard);
            listener.changed();
        }
        Back::Fetch => {
            (me.kept.fetching, me.kept.now) = (false, true);
            me.fetch_next();
            if free {
                me.fetch_more();
            }
        }
        Back::Write => {
            me.kept.writing = false;
            me.write_list();
        }
    }
}

impl State {
    /// The chats that are loaded may have missed something.
    fn doubt(&mut self) {
        self.logs.values_mut().for_each(|log| log.current = false);
    }
}

impl Inner {
    pub fn online(&self) -> bool {
        self.state.conn == Link::Online
    }

    /// Write the list, if there is anything to say that the last one did not.
    pub fn write_list(&mut self) {
        let kept = &mut self.kept;
        if !kept.keeps() || kept.at == 0 || kept.blank {
            return;
        }
        if self.state.conn == Link::Online && !kept.catching {
            kept.at = now_ms();
            for (top, pages) in self.state.pads.take_changed() {
                kept.put_pad(top, pages);
            }
        }
        let mut threads = self.state.threads.clone();
        for (id, was) in &kept.was {
            if let Some(t) = threads.iter_mut().find(|t| t.id == *id) {
                t.status = *was;
            }
        }
        let texts = self.state.unsent.keys().map(|to| self.state.typed(to));
        let theirs = |u: &Unsent| !u.is_empty() && !self.state.saved.only_here(u);
        let list = List {
            format: FORMAT,
            heard: kept.heard,
            at: kept.at,
            projects: self.state.projects.clone(),
            threads,
            queued: self.state.queued.clone(),
            automations: self.state.automations.clone(),
            goals: self.state.goals.values().cloned().collect(),
            limited: self.state.limits.values().cloned().collect(),
            unsent: texts.filter(theirs).collect(),
            chats: kept.chats.clone(),
            pads: kept.pads.clone(),
        };
        let home = kept.home();
        kept.disk.run(move || list.write(&home));
    }

    /// A chat is about to be on screen: read what is kept of it. True if that is all there is to
    /// it, so the computer need not be asked.
    pub fn read_kept(&mut self, id: &ThreadId) -> bool {
        let idle = self.state.idle(id);
        let kept = &mut self.kept;
        let (Some(e), Some(post)) = (kept.chats.get_mut(id), kept.post.clone()) else {
            return false;
        };
        e.read = now_ms();
        let all = !e.stale && idle;
        if let Some(file) = chat_file(&kept.home(), id)
            && kept.reading.insert(id.clone())
        {
            let id = id.clone();
            kept.disk.run(move || {
                let page = fs::read(file).ok();
                let page = page.and_then(|json| serde_json::from_slice(&json).ok());
                post(Back::Read(id, page));
            });
        }
        kept.write_soon();
        all
    }

    /// Read what is kept of the pages that a thread shares; false if nothing is.
    pub fn read_kept_pad(&mut self, top: &ThreadId) -> bool {
        let kept = &mut self.kept;
        let (Some(e), Some(post)) = (kept.pads.get_mut(top), kept.post.clone()) else {
            return false;
        };
        e.read = now_ms();
        let at = e.at;
        if let Some(file) = pad_file(&kept.home(), top)
            && kept.reading_pads.insert(top.clone())
        {
            let top = top.clone();
            kept.disk.run(move || {
                let pages = fs::read(file).ok();
                let pages = pages.and_then(|json| serde_json::from_slice(&json).ok());
                post(Back::ReadPad(top, pages, at));
            });
        }
        kept.write_soon();
        true
    }

    /// Keep what was written on scratchpads until the computer has it, beside the files that wait for
    /// it: Android may end the app. While the computer is there a save takes a moment, so that is
    /// only for when the app may end (`now`) or there is a file already.
    pub fn keep_pads(&mut self, now: bool) {
        let kept = &mut self.kept;
        if kept.post.is_none() {
            return;
        }
        let typed = self.state.pads.typed();
        let file = attach::store(&kept.dir, &kept.computer).join(attach::PADS);
        if typed.is_empty() {
            if std::mem::take(&mut kept.typed) {
                let _ = fs::remove_file(file);
            }
        } else if (now || kept.typed || self.state.conn != Link::Online)
            && let Ok(json) = serde_json::to_vec(&typed)
        {
            // Not on the thread for the storage: Android may end the app before its turn.
            put(&file, &json);
            kept.typed = true;
        }
    }

    /// What is kept of the pages of a thread is about to be here.
    pub fn reads_pad(&self, top: &ThreadId) -> bool {
        self.kept.reading_pads.contains(top)
    }

    fn kept_read(&mut self, id: ThreadId, page: Option<Box<Page>>) {
        self.kept.reading.remove(&id);
        let Some(log) = self.state.logs.get(&id) else {
            return;
        };
        // Something newer may be there by now.
        let waits = log.rows.is_empty() && !log.current;
        let entry = self.kept.chats.get(&id).cloned();
        let card = self.state.load(&id) == Load::Reply;
        if card && entry.as_ref().is_some_and(|e| e.brief) {
            self.kept.more.insert(id.clone());
            self.fetch_soon();
        }
        match (page, entry) {
            (Some(p), Some(e)) if waits => {
                let p = if card { p.cut() } else { *p };
                self.state.on_log(&id, |log, at| {
                    // The reply that is on its way is still to come in.
                    let asked = log.brief;
                    p.open(log, at);
                    log.brief |= asked;
                    log.current = !e.stale;
                    log.saved = if e.stale { e.at } else { 0 };
                });
                self.state.place_cards();
            }
            (None, _) => self.kept.drop_chat(&id),
            _ => {}
        }
        let enough = |log: &Log| !log.brief || self.state.load(&id) == Load::Reply;
        let current = (self.state.logs.get(&id)).is_some_and(|log| log.current && enough(log));
        if !current && self.online() && !self.kept.catching && !self.asks_chat(&id) {
            self.ask_chat(id);
        }
    }

    /// A chat is opened of which only the last reply is needed until now: true if it is to be read
    /// from what this phone keeps, as that has more of it, or is newer.
    pub fn unload(&mut self, id: &ThreadId) -> bool {
        let kept = self.kept.chats.get(id).filter(|e| !e.brief);
        let log = self.state.logs.get_mut(id).filter(|log| log.brief);
        let (Some(e), Some(log)) = (kept, log) else {
            return false;
        };
        let better = log.short || !e.stale;
        if better {
            log.unload();
        }
        better
    }

    /// The chat is not on this phone, and the computer is away.
    pub fn is_missing(&self, id: &ThreadId, log: &crate::log::Log) -> bool {
        let empty = log.rows.is_empty() && !log.current;
        empty && !self.online() && !self.kept.reading.contains(id)
    }

    /// A step of the open chat is looked at: what is kept does not have all of it.
    pub fn whole_chat(&mut self) {
        let id = self.state.open_thread().map(|t| t.id.clone());
        let kept = self.state.log().is_some_and(|log| log.kept);
        if let Some(id) = id.filter(|_| kept && self.online() && !self.kept.catching)
            && !self.asks_chat(&id)
        {
            self.ask_chat(id);
        }
    }

    /// As much of a chat as is needed is on its way.
    pub fn asks_chat(&self, id: &ThreadId) -> bool {
        let brief = self.state.load(id) == Load::Reply;
        let its = |p: &Pending| match p {
            Pending::Timeline(of, _) => of == id,
            Pending::LastReply(of, _) => brief && of == id,
            _ => false,
        };
        self.pending.values().any(its)
    }

    /// Ask for as much of a chat as is needed, and its turns.
    pub fn ask_chat(&mut self, id: ThreadId) {
        self.ask_page(id.clone(), self.state.load(&id));
        self.ask_turns(id);
    }

    pub fn ask_page(&mut self, id: ThreadId, load: Load) {
        let heard = self.kept.heard;
        let req = newest(&id, load);
        let what = match load {
            Load::Page => Pending::Timeline(id, heard),
            Load::Reply => {
                self.state.on_log(&id, |log, _| log.brief = true);
                Pending::LastReply(id, heard)
            }
        };
        self.request(req, what);
    }

    /// The newest page of a thread is here: keep it, once its turns are here too.
    pub fn keep(&mut self, id: ThreadId, heard: u64, page: Page) {
        if self.kept.keeps() && chat_file(&self.kept.home(), &id).is_some() {
            let turns = Request::GetTurns {
                thread_id: id.clone(),
            };
            self.request(turns, Pending::KeepTurns(id, heard, page));
        }
    }

    /// The answer to one of the requests that are only for what is kept.
    pub fn kept_reply(&mut self, what: Pending, reply: crate::Reply) {
        match (what, reply) {
            (
                Pending::Keep(id, heard),
                Ok(Response::TimelinePage {
                    timeline,
                    more,
                    users_before,
                }),
            ) => self.keep(id, heard, Page::new(&timeline, more, users_before)),
            (Pending::KeepTurns(id, heard, mut page), Ok(Response::Turns(turns))) => {
                // It may be gone by now.
                if self.state.thread(&id).is_some() {
                    page.turns = turns;
                    self.kept.put(id.clone(), heard, &page);
                    let whole = |e: &Entry| !e.brief && !e.stale;
                    if page.brief && !self.kept.chats.get(&id).is_some_and(whole) {
                        self.kept.more.insert(id);
                    }
                }
            }
            // It is fetched again after the next turn.
            _ => {}
        }
        self.kept.now &= !self.kept.due.is_empty();
        self.fetch_soon();
    }

    /// Fetch the chat of `more` that was last at work, so that all of it is there without the
    /// computer. One at a time, and none while one is on its way to the screen.
    fn fetch_more(&mut self) {
        if self.kept.now || self.kept.more.is_empty() || !self.online() || self.kept.catching {
            return;
        }
        let busy = |p: &Pending| {
            matches!(
                p,
                Pending::Timeline(..)
                    | Pending::LastReply(..)
                    | Pending::Earlier(..)
                    | Pending::Around(..)
                    | Pending::Later(..)
                    | Pending::Found(..)
                    | Pending::Keep(..)
                    | Pending::KeepTurns(..)
            )
        };
        if self.pending.values().any(busy) {
            return self.fetch_soon();
        }
        // What was read before it gives way, see `prune`.
        let fits = |id: &ThreadId| {
            let read = self.kept.chats.get(id).map_or(i64::MAX, |e| e.read);
            let chats = self.kept.chats.values().chain(self.kept.pads.values());
            let size: usize = chats.filter(|e| e.read >= read).map(|e| e.size).sum();
            size + MORE_ROOM < CHATS_MOST
        };
        let all = self.state.threads.iter();
        let last = all.filter(|t| self.kept.more.contains(&t.id) && fits(&t.id));
        let last = last.max_by_key(|t| t.updated_at).map(|t| t.id.clone());
        let Some(id) = last else {
            return self.kept.more.clear();
        };
        self.kept.more.remove(&id);
        let what = Pending::Keep(id.clone(), self.kept.heard);
        self.request(newest(&id, Load::Page), what);
    }

    /// Fetch the next chat that is due: one at a time, so that other requests get their turn.
    pub fn fetch_next(&mut self) {
        let busy = |p: &Pending| matches!(p, Pending::Keep(..) | Pending::KeepTurns(..));
        if !self.kept.now || !self.online() || self.kept.catching || self.pending.values().any(busy)
        {
            return;
        }
        while let Some(id) = self.kept.due.pop() {
            if self.state.thread(&id).is_some() {
                let what = Pending::Keep(id.clone(), self.kept.heard);
                return self.request(newest(&id, Load::Page), what);
            }
        }
        self.kept.now = false;
    }

    /// Before an event is applied. On a metered network only the chats that are open are fetched
    /// after a turn; the others stay marked as old.
    pub fn kept_event(&mut self, e: &Event, listener: &dyn Listener) {
        self.kept.blank = false;
        self.kept.write_soon();
        if let Event::ThreadUpdated(t) = e {
            self.kept.was.retain(|(id, _)| *id != t.id);
        }
        if let Event::ThreadDeleted { thread_id } = e {
            self.kept.drop_chat(thread_id);
            self.kept.drop_pad(thread_id);
            self.kept.touched.remove(thread_id);
            return;
        }
        let Some(id) = changes(e) else { return };
        self.kept.touch(id);
        if self.kept.catching
            && let Some(log) = self.state.logs.get_mut(id)
        {
            // What was streamed meanwhile is not sent again.
            log.current = false;
        }
        let done = matches!(
            e,
            Event::TurnCompleted { .. }
                | Event::TurnCheckpointed { .. }
                | Event::ThreadRewound { .. }
        );
        let had = self.kept.chats.contains_key(id) || self.state.logs.contains_key(id);
        let own = |t: &Thread| t.parent_id.is_none() && !self.kept.catching;
        if done
            && self.kept.keeps()
            && (had || self.state.thread(id).is_some_and(own))
            && !self.kept.due.contains(id)
            && (self.state.logs.contains_key(id) || listener.unmetered())
        {
            self.kept.due.push(id.clone());
        }
        self.fetch_soon();
    }

    fn fetch_soon(&mut self) {
        let kept = &mut self.kept;
        let wait = match (kept.due.is_empty(), kept.more.is_empty()) {
            (false, _) => CHAT_WAIT,
            (_, false) => MORE_WAIT,
            _ => return,
        };
        if !kept.now && !std::mem::replace(&mut kept.fetching, true) {
            kept.later(wait, Back::Fetch);
        }
    }

    /// A connection has begun. `listed`: with a whole list, so nobody knows what happened to the
    /// chats meanwhile.
    pub fn kept_online(&mut self, listed: bool) {
        self.kept.refused = 0;
        self.kept.blank = false;
        self.kept.catching = !listed;
        for (id, was) in std::mem::take(&mut self.kept.was) {
            if let Some(t) = self
                .state
                .threads
                .iter_mut()
                .find(|t| t.id == id && !listed)
            {
                t.status = was;
            }
        }
        if listed {
            let at = self.kept.at;
            for e in self.kept.chats.values_mut().filter(|e| !e.stale) {
                (e.stale, e.at) = (true, at);
            }
            self.state.doubt();
            self.kept.at = now_ms();
        }
    }

    /// The whole list is in place: what it does not name is gone.
    pub fn kept_listed(&mut self) {
        let gone = |id: &&ThreadId| self.state.thread(id).is_none();
        let gone: Vec<_> = self.kept.chats.keys().filter(gone).cloned().collect();
        gone.iter().for_each(|id| self.kept.drop_chat(id));
        let gone = |id: &&ThreadId| self.state.thread(id).is_none();
        let gone: Vec<_> = self.kept.pads.keys().filter(gone).cloned().collect();
        gone.iter().for_each(|id| self.kept.drop_pad(id));
        self.state.forget_pads();
        self.kept.write_soon();
    }

    /// All that was missed is here: true if the list came from what was kept, and only now is the
    /// computer's.
    pub fn caught_up(&mut self) -> bool {
        self.kept.catching = false;
        self.kept.at = now_ms();
        self.fetch_soon();
        let old = !self.state.listed;
        if old {
            let same = bunshn_protocol::Snapshot {
                projects: self.state.projects.clone(),
                threads: self.state.threads.clone(),
                queued: self.state.queued.clone(),
                automations: self.state.automations.clone(),
                goals: self.state.goals.values().cloned().collect(),
                limited: self.state.limits.values().cloned().collect(),
                ..Default::default()
            };
            self.state.take(same);
        }
        old
    }

    /// The connection is gone, or did not come about.
    pub fn kept_offline(&mut self, link: &Link) {
        if self.online() {
            self.write_list();
        }
        match link {
            Link::Unknown => self.kept.refused += 1,
            _ => self.kept.refused = 0,
        }
        // Once may be a token that was swapped at this moment.
        if self.kept.refused == 2 {
            self.wipe();
        }
        self.kept_sweep();
    }

    /// The computer does not know this phone any more: delete what was read from it. It may only be
    /// that the token ran out, which the computer says in the same words, so what is typed, picked
    /// and said here stays until the user unpairs.
    fn wipe(&mut self) {
        self.kept.clear(false);
        self.search.forget(&self.computer);
        self.day.forget(&self.computer);
        if let Some(live) = self.live.get_mut(&self.computer) {
            live.ends();
        }
        let was = std::mem::take(&mut self.state);
        let now = &mut self.state;
        now.store = was.store;
        (now.unsent, now.saved) = (was.unsent, was.saved);
        (now.staged, now.waits) = (was.staged, was.waits);
        now.pads = was.pads;
        now.pads.drop_saved();
        self.kept.at = 0;
        self.start_over();
    }

    /// The next connection gets the whole list.
    fn start_over(&mut self) {
        self.kept.heard = 0;
        if let Some(net) = &self.net {
            net.at.heard.store(0, std::sync::atomic::Ordering::Relaxed);
        }
    }

    /// Once a day: delete what is too old, also of a computer that stays away.
    pub fn kept_sweep(&mut self) {
        let now = now_ms();
        if self.kept.post.is_none() || now - self.kept.swept < DAY {
            return;
        }
        let paired = self.computers.list.iter();
        let paired = paired.map(|c| crate::id_of(&c.pairing)).collect();
        self.kept.sweep(paired);
        self.kept.prune(now);
        let away = !self.online() && self.kept.at > 0;
        if away && now - self.kept.at > AGE {
            self.kept.clear(false);
            self.kept.at = 0;
            self.state.expire();
            self.start_over();
        }
    }

    /// When what is on screen was last up to date, while the computer is away.
    fn saved_at(&self) -> Option<i64> {
        let missing = |log| {
            let open = self.state.open_thread();
            open.is_some_and(|t| self.is_missing(&t.id, log))
        };
        if self.state.log().is_some_and(missing) {
            return None;
        }
        let saved = self.state.log().map_or(0, |log| log.saved);
        let at = if saved > 0 { saved } else { self.kept.at };
        let kept = self.kept.keeps() && !self.kept.blank;
        (kept && !self.online() && at > 0).then_some(at)
    }
}

impl State {
    /// What is known of the computer is too old to be shown.
    fn expire(&mut self) {
        self.apply_snapshot(Default::default());
        self.listed = false;
        self.asks.clear();
        self.unasked.clear();
        self.pads.drop_saved();
    }
}

/// Delete all that is on this phone of a computer: the user unpairs it.
pub fn delete(me: &mut Inner, dir: &Path, computer: &str) {
    let _ = fs::remove_dir_all(attach::store(dir, computer));
    me.drop_here(computer);
    delete_chats(me, dir, computer);
}

/// Delete what was read from a computer, not what is only here.
pub fn delete_chats(me: &mut Inner, dir: &Path, computer: &str) {
    me.search.forget(computer);
    me.day.forget(computer);
    let chats = home(dir, computer);
    me.kept.disk.run(move || _ = fs::remove_dir_all(chats));
}

fn newest(id: &ThreadId, load: Load) -> Request {
    Request::GetTimelinePage {
        thread_id: id.clone(),
        before: None,
        limit: load.limit(PAGE),
    }
}

#[uniffi::export]
impl Core {
    /// When what is on screen was last up to date, Unix milliseconds, while the computer is away.
    /// The open chat's, else the thread list's; none if nothing is there.
    pub fn saved_at(&self) -> Option<i64> {
        lock(&self.inner).saved_at()
    }

    /// Whether chats are kept on this phone, to be read without the computer.
    pub fn keeps_chats(&self) -> bool {
        !self.dir.join(OFF).exists()
    }

    /// Keep chats from now on, or not: then those of all computers are deleted. What was typed and
    /// not sent stays.
    pub fn keep_chats(&self, on: bool) {
        let mut me = lock(&self.inner);
        let off = self.dir.join(OFF);
        let done = match on {
            true => fs::remove_file(&off),
            false => fs::write(&off, ""),
        };
        if done.is_ok() {
            me.kept.off = !on;
        }
        // Deleted in any case: that is what the user asked for.
        if !on {
            me.kept.dir.clone_from(&self.dir);
            me.kept.clear(true);
        } else if me.online() {
            me.kept.blank = false;
            me.write_list();
        }
        drop(me);
        self.listener.changed();
    }

    /// Delete the chats kept of all computers, and start again.
    pub fn clear_chats(&self) {
        let mut me = lock(&self.inner);
        me.kept.dir.clone_from(&self.dir);
        me.kept.clear(true);
        if me.online() {
            me.kept.blank = false;
            me.write_list();
        }
        drop(me);
        self.listener.changed();
    }

    /// Whether something for a computer was typed, picked or said here and is nowhere else.
    pub fn has_unsent(&self, id: String) -> bool {
        let me = lock(&self.inner);
        let store = attach::store(&self.dir, &id);
        let here = me.computer == id
            && (me.state.only_here()
                || me.state.pads.unsaved()
                || !me.until_online.is_empty()
                || me.hold.is_some());
        let typed = me.here.0.texts.iter().any(|t| t.env == id);
        here || typed || attach::holds(&store)
    }
}

#[cfg(test)]
impl Kept {
    pub fn disk_job(&mut self, job: impl FnOnce() + Send + 'static) {
        self.disk.run(job);
    }

    pub fn fetch_now(&mut self) {
        self.now = true;
    }

    /// So much time goes by.
    pub fn age(&mut self, by: i64) {
        self.at -= by;
        self.swept -= by;
        self.chats.values_mut().for_each(|e| e.at -= by);
        self.pads.values_mut().for_each(|e| e.at -= by);
    }
}
