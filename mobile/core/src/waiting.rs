//! Messages that are kept on this phone until their server has them, for all computers in one list
//! (`bunshn_client::outbox` has the rules). Only the computer in use is sent to: those for another
//! one go when it is the one again. An older server gets them as before, by `Inner::post`.

use std::fs;
use std::sync::{Arc, Mutex};

use bunshn_client::outbox::{HereFile, Next, Outbox, Waiting};
use bunshn_client::review::brief;
use bunshn_client::{goals, random_hex};
use bunshn_protocol::{
    FileAt, MessageTo, Reads, Request, Response, Shows, Thread, Unsent, UnsentFile,
};

use crate::attach::{self, At, Attached, Picked};
use crate::chat::{Detail, Item, Shown};
use crate::quick::QuickEnd;
use crate::{Core, Inner, Link, Pending, Reply, key, lock, now_ms};

/// What the id of such a file begins with (`Attached::id`).
const FILE: &str = "waiting ";
const GONE: &str = "The thread is gone. Your message is in a new one.";
const UNKNOWN: &str = "Bunshn cannot tell if this message arrived. Look at the chat before you \
                       send it again.";

/// A command that Bunshn acts on itself: it does not wait, as what it does is about now.
pub fn own_command(text: &str) -> bool {
    let text = text.trim();
    let first = text.split_whitespace().next().unwrap_or_default();
    goals::command(text).is_some()
        || ["/mcp", "/clear"].contains(&text)
        || ["/settle", "/btw", "/side"].contains(&first)
}

impl Inner {
    /// Take up what an earlier run left. Says what is to be told to the user.
    pub fn open_waiting(&mut self) -> Option<String> {
        let store = self.store.as_ref()?;
        self.waiting_files = store.waiting_dir();
        let (list, note) = store.read_waiting();
        self.outbox = Outbox::new(list);
        self.mirror_waiting();
        note
    }

    /// Whether `text` goes by the list when it is sent.
    pub fn queues(&self, text: &str) -> bool {
        !self.computer.is_empty()
            && self.store.is_some()
            && self.outbox.takes(&self.computer)
            && !own_command(text)
    }

    /// Whether a message of a new thread is kept for `to`: a second one stays in its box.
    pub fn first_waits(&self, to: &MessageTo) -> bool {
        let mut its = self.outbox.of(to).filter(|w| w.env == self.computer);
        !matches!(to, MessageTo::Thread(_)) && its.next().is_some()
    }

    /// New threads whose first message waits have no text in a box to be listed by.
    pub fn mirror_waiting(&mut self) {
        let new =
            |w: &&Waiting| w.env == self.computer && !matches!(w.message.to, MessageTo::Thread(_));
        let new = self.outbox.list().iter().filter(new);
        self.state.outgoing = new
            .map(|w| {
                let mut u = w.message.clone();
                if u.text.is_empty() {
                    u.text = w.names().join(", ");
                }
                u
            })
            .collect();
    }

    /// Write the list to the disk. The error says why it is not there.
    pub fn write_waiting(&mut self) -> Result<(), String> {
        self.mirror_waiting();
        let done = match &self.store {
            Some(store) => {
                self.waiting_version += 1;
                let written = store.write_waiting(self.waiting_version, self.outbox.list());
                written.map_err(|e| format!("This phone could not keep the message: {e}"))
            }
            None => Err("This phone cannot keep messages.".to_owned()),
        };
        self.unwritten = done.is_err();
        done
    }

    /// A message as it is to be kept.
    fn waiting_of(&mut self, mut u: Unsent) -> Option<Waiting> {
        let to = u.to.clone();
        let new = !matches!(to, MessageTo::Thread(_));
        if new && u.setup.is_none() {
            u.setup = self.state.setup_to_keep(&to);
        }
        let mut w = Waiting::new(self.computer.clone(), u, now_ms())?;
        w.project = self.state.project_of(&to).cloned();
        let thread = to.thread().and_then(|id| self.state.thread(id));
        if new {
            // As `start_in_steps`: only a switch that the server would not set by itself.
            let parent = thread.filter(|_| matches!(to, MessageTo::Child(_)));
            let setup = w.message.setup.as_ref();
            let inherited = parent.is_some_and(|p| {
                setup.is_some_and(|s| s.provider == p.provider) && self.state.thread_extra(&p.id)
            });
            let known = self.state.offers.runs.get().is_some();
            let on = match known {
                true => Some(self.state.extra_on(&to)),
                false => self.state.switches.get(&to).copied(),
            };
            w.extra = on.filter(|on| *on != inherited);
        } else {
            w.open = thread.is_none_or(|t| t.settled_at.is_none() && !t.archived);
        }
        Some(w)
    }

    /// Take what is in a box into the list; `Core::send` and dictation end up here. Without the
    /// files shared after `cut`.
    pub fn queue_box(&mut self, to: &MessageTo, cut: u64) {
        if self.starting(to).is_some() || self.first_waits(to) {
            return;
        }
        self.state.waits.remove(to);
        if let Err(Some(why)) = self.state.ready(to, cut) {
            self.error = why;
            return;
        }
        let mut u = self.state.typed(to);
        u.text = u.text.trim().to_owned();
        let left = self.state.split(&mut u, cut);
        let its = |s: &&attach::Staged| s.to == *to && !(s.shared && s.id > cut);
        let here: Vec<_> = self.state.staged.iter().filter(its).cloned().collect();
        if u.is_empty() && here.is_empty() {
            return;
        }
        // Those with their bytes here are kept with them: an upload does not last.
        u.files.retain(|f| !here.iter().any(|s| s.is(&f.at)));
        let Some(mut w) = self.waiting_of(u) else {
            return;
        };
        let mut moves = Vec::new();
        for s in &here {
            let Ok(id) = random_hex(16) else { return };
            let (name, size) = s.goes();
            let up = match &s.at {
                // Its number is when it was picked: it was uploaded no earlier.
                At::There(upload) => Some((upload.clone(), s.id as i64)),
                _ => None,
            };
            moves.push((s.file(&self.state.store), self.waiting_files.join(&id)));
            w.files.push(HereFile { id, name, size, up });
        }
        let id = w.id.clone();
        self.outbox.add(w);
        self.error.clear();
        // The list first: if the app ends before the files are there, the box still has them.
        let written = self.write_waiting();
        let mut why = written.err().filter(|_| self.state.conn != Link::Online);
        let mut moved = 0;
        if why.is_none() && !moves.is_empty() {
            let _ = fs::create_dir_all(&self.waiting_files);
            for (from, at) in &moves {
                if let Err(e) = fs::rename(from, at) {
                    why = Some(format!("This phone could not keep the message: {e}"));
                    break;
                }
                moved += 1;
            }
        }
        if let Some(why) = why {
            for (from, at) in &moves[..moved] {
                let _ = fs::rename(at, from);
            }
            self.outbox.answered(&id);
            let _ = self.write_waiting();
            self.error = why;
            return;
        }
        for s in here {
            self.state.unstage(s.id);
        }
        self.state.put(Unsent {
            files: left,
            ..Unsent::nothing(to.clone())
        });
        self.save();
    }

    /// Keep a message that is not in a box: a retry, or what was dictated on the home screen.
    /// Gives its number; else why it is not kept, with the message.
    pub fn queue(&mut self, u: Unsent) -> Result<String, Box<(Unsent, String)>> {
        let Some(w) = self.waiting_of(u.clone()) else {
            let why = "This phone could not keep the message.".to_owned();
            return Err(Box::new((u, why)));
        };
        let id = w.id.clone();
        self.outbox.add(w);
        if let Err(why) = self.write_waiting()
            && self.state.conn != Link::Online
        {
            self.outbox.answered(&id);
            self.mirror_waiting();
            return Err(Box::new((u, why)));
        }
        Ok(id)
    }

    /// Put a message that is not in the list any more back into its box, before what was typed
    /// since; `there`: its thread still is.
    pub fn give_back(&mut self, w: Waiting, there: bool, note: String) {
        let mut u = w.to_box(there);
        if self.state.project_of(&u.to).is_none() {
            // "No project", which each server has.
            let none = (self.state.projects.iter()).find(|p| p.main_thread().is_none());
            if let Some(p) = none.or(self.state.project_for_new(None)) {
                (u.to, u.setup) = (MessageTo::New(p.id.clone()), None);
            }
        }
        let to = u.to.clone();
        self.state.restore(u);
        let mut lost = Vec::new();
        for f in w.files {
            let path = self
                .waiting_files
                .join(&f.id)
                .to_string_lossy()
                .into_owned();
            let picked = Picked {
                name: f.name,
                path,
                size: f.size,
                smaller: String::new(),
                no_location: false,
            };
            match attach::stage(&self.state.store, &to, &picked, false) {
                Ok(staged) => self.state.staged.push(staged),
                Err(why) => lost.push(why),
            }
        }
        // Also those of the later ones that came with it.
        let list = self.outbox.list();
        let gone = |id: &String, _: &mut _| !list.iter().any(|w| w.id == *id);
        for (_, waiter) in self.hearing.extract_if(gone) {
            let why = note.clone();
            let _ = waiter.try_send(QuickEnd::Draft { why, key: key(&to) });
        }
        lost.insert(0, note);
        self.error = lost.join("\n");
        // The box is on the disk before the list lets go.
        self.save();
        let _ = self.write_waiting();
    }

    /// Those of a thread that is gone go to the box of a new one.
    pub fn take_orphans(&mut self) {
        if !self.online() || !self.state.listed || self.kept.catching {
            return;
        }
        let (env, state) = (&self.computer, &self.state);
        let gone = self.outbox.take_out(|w| {
            let thread = w.message.to.thread();
            w.env == *env && thread.is_some_and(|t| state.thread(t).is_none())
        });
        for w in gone {
            self.give_back(w, false, GONE.to_owned());
        }
    }

    /// The server answered `Request::SendMessage`.
    pub fn message_answered(&mut self, id: &str, reply: Reply) {
        // Not if it was taken out meanwhile.
        let w = match &reply {
            Ok(_) => self.outbox.answered(id),
            Err(_) => self.outbox.refused(id),
        };
        let Some(w) = w else {
            return;
        };
        let mut u = w.to_box(true);
        u.files.extend(w.files.iter().map(|f| UnsentFile {
            at: FileAt::Upload(String::new()),
            name: f.name.clone(),
            size: f.size,
        }));
        match reply {
            Ok(answer) => {
                let _ = self.write_waiting();
                if let Some(waiter) = self.hearing.remove(id) {
                    let _ = waiter.try_send(QuickEnd::Sent);
                }
                if let Response::Thread(t) = answer {
                    self.came_started(u, t);
                }
            }
            Err(e) => {
                self.live().refused(&u.to, &u.text);
                self.give_back(w, true, e.message);
            }
        }
    }

    fn came_started(&mut self, u: Unsent, t: Thread) {
        self.live().made(&u.to, &u.text, &t.id);
        self.state.switches.remove(&u.to);
        if self.state.started(u, t) {
            self.load(true);
        }
        self.save();
    }

    /// An older server: as if it was sent just now.
    fn as_before(&mut self, w: Waiting, message: Unsent) {
        let _ = self.write_waiting();
        // `post` queues behind what is on its way.
        self.outbox.sent_before(&w.env, &message.to);
        if let Some(on) = w.extra {
            self.state.switches.insert(message.to.clone(), on);
        }
        if !w.pasted.is_empty() {
            let texts = w.pasted;
            self.request(Request::NotTyped { texts }, Pending::Other);
        }
        match self.hearing.remove(&w.id) {
            Some(waiter) => self.post_as(message, |u| Pending::Quick(u, waiter)),
            None => self.post(message),
        }
    }

    /// Those who wait to hear of a message from the home screen: no answer comes now.
    pub fn stop_hearing(&mut self) {
        for (_, waiter) in self.hearing.drain() {
            let _ = waiter.try_send(QuickEnd::Waits);
        }
    }

    /// The messages of the open chat that its server does not have yet.
    pub fn waiting_items(&self, to: &MessageTo) -> Vec<Shown> {
        let offline = self.state.conn != Link::Online;
        let its = self.outbox.of(to).filter(|w| w.env == self.computer);
        its.map(|w| {
            let (line, take_back) = match (offline, w.tried) {
                (false, _) => ("", false),
                (true, None) => ("Goes when connected", self.outbox.is_free(w)),
                (true, Some(_)) => ("Checks when connected", false),
            };
            let there = w.message.files.iter().cloned().map(attach::there);
            let here = w.files.iter().map(|f| Attached {
                id: format!("{FILE}{}", f.id),
                picture: attach::is_picture(&f.name),
                name: f.name.clone(),
                line: String::new(),
                part: 1.,
                failed: false,
                photo: None,
            });
            let item = Item::Waiting {
                id: w.id.clone(),
                text: brief(&w.message.text),
                files: there.chain(here).collect(),
                line: line.to_owned(),
                take_back,
            };
            Shown::plain(format!("waiting {}", w.id), item)
        })
        .collect()
    }

    /// The path of a file of a message that waits, by its `Attached::id`.
    pub fn waiting_file(&self, id: &str) -> Option<std::path::PathBuf> {
        let id = id.strip_prefix(FILE)?;
        let safe = !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit());
        safe.then(|| self.waiting_files.join(id))
    }
}

/// Send what can go now. Again after each answer.
pub fn push(inner: &Arc<Mutex<Inner>>, me: &mut Inner) {
    if me.state.conn != Link::Online || me.kept.catching {
        return;
    }
    loop {
        let next = me.outbox.next(&me.computer, now_ms(), me.reads);
        if next.is_empty() {
            break;
        }
        for next in next {
            match next {
                Next::Upload { id, to, file } => upload(inner, me, id, to, file),
                Next::Send { out, pasted } => {
                    // Connected: it goes also if the disk takes no more.
                    let _ = me.write_waiting();
                    if !pasted.is_empty() {
                        me.request(Request::NotTyped { texts: pasted }, Pending::Other);
                    }
                    me.live().wrote(&out.message.to, &out.message.text);
                    let id = out.id.clone();
                    me.request(Request::SendMessage(out), Pending::Message(id));
                }
                Next::AsBefore { w, message } => me.as_before(w, message),
                Next::Unknown(w) => me.give_back(w, true, UNKNOWN.to_owned()),
            }
        }
    }
}

fn upload(inner: &Arc<Mutex<Inner>>, me: &Inner, id: String, to: MessageTo, file: HereFile) {
    let (inner, conn) = (inner.clone(), me.conn);
    let path = me.waiting_files.join(&file.id);
    std::thread::spawn(move || {
        let bytes = fs::read(path);
        let mut me = lock(&inner);
        // `disconnected` has freed it.
        if me.conn != conn || me.state.conn != Link::Online {
            return;
        }
        match bytes {
            Ok(bytes) => {
                let name = file.name;
                let req = Request::Upload { to, name, bytes };
                me.request(req, Pending::WaitingUpload(id, file.id));
            }
            Err(e) => {
                if let Some(w) = me.outbox.refused(&id) {
                    let why = format!("“{}” could not be read: {e}", file.name);
                    me.give_back(w, true, why);
                    push(&inner, &mut me);
                }
            }
        }
    });
}

#[uniffi::export]
impl Core {
    /// How the user reads on this phone now: how much of the agent's work the chat shows, and
    /// whether new replies are read aloud. It goes with each message.
    pub fn reads_as(&self, detail: Detail, aloud: bool) {
        let shows = match detail {
            Detail::ShowAll => Shows::All,
            Detail::Summarised => Shows::Summarised,
            Detail::Minimal => Shows::Minimal,
        };
        lock(&self.inner).reads = Reads { shows, aloud };
    }

    /// Put a message that waits (`Item::Waiting`) back into the message box.
    pub fn take_back(&self, id: String) {
        {
            let mut me = lock(&self.inner);
            if let Some(w) = me.outbox.take_back(&id) {
                me.give_back(w, true, String::new());
                crate::upload(&self.inner, &mut me);
            }
        }
        self.listener.changed();
    }
}
