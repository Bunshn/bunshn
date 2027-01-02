//! Messages that wait for their server (`bunshn_client::outbox`): written down before their box
//! lets go of them, shown under the chat while there is no connection, and sent by themselves.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    io,
    sync::Arc,
};

use bunshn_client::here::{self, Store};
use bunshn_client::outbox::{HereFile, Next, Outbox, Waiting};
use bunshn_protocol::{
    FileAt, MessageTo, Outgoing, Project, Reads, Request, Response, Role, Shows, Thread, UnsentFile,
};
use gpui_kit::component::{
    Sizable as _,
    button::{Button, ButtonVariants as _},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::msgbox::Seat;
use crate::net::Reply;
use crate::settings::ChatDetail;
use crate::sidebar::icon;
use crate::theme::{self, palette};
use crate::timeline::{self, hash};
use crate::windows::UpdateAt as _;
use crate::{BunshnApp, env::EnvId};

const GONE: &str = "The thread is gone. Your message is in a new one.";
const SETTLED: &str = "The thread was settled. Your message is in its box.";
const UNKNOWN: &str = "Bunshn cannot tell if this message arrived. Look at the chat before you \
                       send it again.";

#[derive(Default)]
pub(crate) struct OutboxState {
    pub list: Outbox,
    /// Of the list on the disk.
    version: u64,
    /// Writes of the list, one after the other: the first is on its way.
    writes: VecDeque<Write>,
    /// On their way back to their box: still on the disk, with their files.
    leaving: Vec<Waiting>,
    /// Back in their box, which the disk did not take yet.
    unsaved: Vec<Waiting>,
    /// The environments it has heard a connect of.
    told: HashSet<EnvId>,
    /// The environments whose connection was lost, until it is back.
    pub lost: HashSet<EnvId>,
    /// Counts each server's connections and their ends: what was begun on an earlier one is not
    /// sent.
    epochs: HashMap<EnvId, u64>,
}

type Then = Box<dyn FnOnce(&mut BunshnApp, io::Result<()>, &mut Window, &mut Context<BunshnApp>)>;

/// A write of the list as it is when its turn comes.
struct Write {
    /// These are in their boxes now: the list lets go of them once those are on the disk.
    gone: Vec<Waiting>,
    then: Then,
}

impl OutboxState {
    /// What a box lets go of may not be in the list on the disk yet, and the other way round: the
    /// boxes are not written meanwhile.
    pub fn storing(&self) -> bool {
        !self.writes.is_empty() || !self.leaving.is_empty()
    }

    fn epoch(&self, env: &str) -> u64 {
        self.epochs.get(env).copied().unwrap_or_default()
    }

    fn turned(&mut self, env: &str) {
        *self.epochs.entry(env.to_owned()).or_default() += 1;
    }

    /// All that the disk has to hold.
    fn all(&self) -> Vec<Waiting> {
        self.list
            .list()
            .iter()
            .chain(&self.leaving)
            .chain(&self.unsaved)
            .cloned()
            .collect()
    }
}

/// What is said under a message that the chat shows before the server has it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Mark {
    /// Nothing: its server is there.
    Sends,
    /// It never left: it can be taken back.
    Free,
    /// The server may have it.
    Tried,
}

impl Mark {
    fn words(self) -> Option<&'static str> {
        match self {
            Mark::Sends => None,
            Mark::Free => Some("Goes when connected"),
            Mark::Tried => Some("Checks when connected"),
        }
    }
}

/// How this device shows the chat.
fn reads(detail: ChatDetail, aloud: bool) -> Reads {
    let shows = match detail {
        ChatDetail::ShowAll => Shows::All,
        ChatDetail::Summarised => Shows::Summarised,
        ChatDetail::Minimal => Shows::Minimal,
    };
    Reads { shows, aloud }
}

fn no_disk() -> io::Error {
    io::Error::other("another copy of Bunshn has this computer's drafts")
}

impl BunshnApp {
    /// Take up what the last run left, which goes at the connect.
    pub(crate) fn load_outbox(&mut self) {
        let Some(store) = &self.unsent.store else {
            return;
        };
        let (list, note) = store.read_waiting();
        self.outbox.list = Outbox::new(list);
        if let Some(note) = note {
            let had = self.unsent.note.take();
            self.unsent.note = Some(had.map_or(note.clone(), |had| format!("{had} {note}")));
        }
    }

    /// Whether a message of the box `to` can be written without a connection.
    pub(crate) fn keeps_messages(&self, to: &MessageTo) -> bool {
        let env = self.unsent_env(to);
        env.is_some_and(|e| {
            let id = &e.cfg.id;
            // A connection that it was not told of is not its to use.
            let knows = !e.connected() || self.outbox.told.contains(id);
            knows && self.outbox.list.takes(id)
        })
    }

    fn there(&self, to: &MessageTo) -> bool {
        self.unsent_env(to).is_some_and(|e| e.connected())
    }

    /// Whether the first message of a new thread waits or is on its way.
    pub(crate) fn starts_later(&self, to: &MessageTo) -> bool {
        !matches!(to, MessageTo::Thread(_)) && self.outbox.list.of(to).next().is_some()
    }

    /// Keep `u`, which its box holds, and send it as soon as it can go.
    pub(crate) fn outbox_add(
        &mut self,
        u: bunshn_protocol::Unsent,
        steer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let to = u.to.clone();
        let Some(env) = self.unsent_env(&to).map(|e| e.cfg.id.clone()) else {
            return;
        };
        // The box holds it, or it came from a button that has no box.
        let from_box = self.typed(&to, cx).text.trim() == u.text;
        let extra = self.extra_for(&u);
        let project = self.project_of(&to).cloned();
        let thread = self.threads.iter().find(|t| Some(&t.id) == to.thread());
        let open = !matches!(to, MessageTo::Thread(_))
            || thread.is_none_or(|t| t.settled_at.is_none() && !t.archived);
        let files = match from_box {
            true => self.files_here(&to, &env),
            false => Vec::new(),
        };
        let Some(mut w) = Waiting::new(env.clone(), u, timeline::now_ms()) else {
            return;
        };
        w.files = (files.into_iter())
            .map(|f| HereFile {
                id: f.id,
                name: f.name,
                size: f.size,
                up: None,
            })
            .collect();
        (w.steer, w.extra, w.project, w.open) = (steer, extra, project, open);
        if from_box {
            w.pasted = self.pasted.remove(&to).unwrap_or_default();
            w.pasted.extend(self.came.remove(&to).unwrap_or_default());
        }
        let id = w.id.clone();
        self.outbox.list.add(w);
        // The list first: the write of the boxes waits for it.
        self.outbox_store(Vec::new(), window, cx, move |app, written, window, cx| {
            if let Err(e) = written
                && !app.env(&env).is_some_and(|e| e.connected())
                && let Some(w) = app.outbox.list.take_back(&id)
            {
                let why = format!("Message not kept: {e}");
                return app.outbox_back(w, true, Some(why), window, cx);
            }
            app.outbox_run(&env, window, cx);
        });
        if from_box {
            self.drop_files(&to);
            self.put_typed(bunshn_protocol::Unsent::nothing(to), window, cx);
        }
        self.stick_bottom();
        self.outbox_changed(cx);
    }

    fn outbox_changed(&mut self, cx: &mut Context<Self>) {
        self.sync_kid_list();
        cx.notify();
    }

    /// Write the list, off the window's thread. Those `gone` go to their boxes: they stay on the
    /// disk until the boxes are there.
    fn outbox_store(
        &mut self,
        gone: Vec<Waiting>,
        window: &mut Window,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, io::Result<()>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let then = Box::new(then);
        self.outbox.writes.push_back(Write { gone, then });
        if self.outbox.writes.len() == 1 {
            self.outbox_write(window, cx);
        }
    }

    /// Do the first of the writes, then the rest.
    fn outbox_write(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(next) = self.outbox.writes.front_mut() else {
            return;
        };
        let gone = std::mem::take(&mut next.gone);
        let store = self.unsent.store.clone();
        let mut with = self.outbox.all();
        let boxes = match gone.is_empty() && self.outbox.unsaved.is_empty() {
            true => None,
            false => {
                with.extend(gone.iter().cloned());
                self.unsent_write(cx)
            }
        };
        self.outbox.unsaved.extend(gone);
        let list = &self.outbox;
        let without: Vec<Waiting> = (list.list.list().iter())
            .chain(&list.leaving)
            .cloned()
            .collect();
        self.outbox.version += 2;
        let version = self.outbox.version;
        let write = cx.background_executor().spawn(async move {
            let store: Arc<Store> = store.ok_or_else(no_disk)?;
            store.write_waiting(version - 1, &with)?;
            if let Some(boxes) = boxes {
                boxes();
                if store.failed() {
                    return Ok(false);
                }
                store.write_waiting(version, &without)?;
            }
            Ok(true)
        });
        cx.spawn_in(window, async move |this, cx| {
            let written = write.await;
            this.update_at(cx, |app, window, cx| {
                if matches!(written, Ok(true)) {
                    app.outbox.unsaved.clear();
                }
                let Some(done) = app.outbox.writes.pop_front() else {
                    return;
                };
                // Before `then`, which may add one.
                let more = !app.outbox.writes.is_empty();
                (done.then)(app, written.map(drop), window, cx);
                if more {
                    app.outbox_write(window, cx);
                }
                app.save_unsent(cx);
            })
            .ok();
        })
        .detach();
    }

    /// The list, at once: the app ends.
    pub(crate) fn outbox_write_now(&mut self) {
        self.outbox.leaving.append(&mut self.outbox.unsaved);
        let list = self.outbox.all();
        self.outbox.leaving.clear();
        self.outbox.writes.clear();
        if let Some(store) = &self.unsent.store {
            self.outbox.version += 1;
            let _ = store.write_waiting(self.outbox.version, &list);
        }
    }

    pub(crate) fn outbox_connected(&mut self, env: &str) {
        self.outbox.turned(env);
        self.outbox.lost.remove(env);
        self.outbox.told.insert(env.to_owned());
        self.outbox.list.connected(env);
    }

    pub(crate) fn outbox_disconnected(&mut self, env: &str, lost: bool) {
        self.outbox.turned(env);
        if lost {
            self.outbox.lost.insert(env.to_owned());
        }
        self.outbox.list.disconnected(env);
        self.sync_kid_list();
    }

    /// Send what can go to `env` now.
    pub(crate) fn outbox_run(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.env(env).is_some_and(|e| e.connected()) {
            return;
        }
        let reads = reads(self.settings.chat_detail, self.settings.aloud.every);
        let next = self.outbox.list.next(env, timeline::now_ms(), reads);
        if next.is_empty() {
            return;
        }
        let (mut sends, mut removed) = (Vec::new(), false);
        for step in next {
            match step {
                Next::Upload { id, to, file } => self.outbox_upload(env, id, to, file, window, cx),
                Next::Send { out, pasted } => sends.push((out, pasted)),
                Next::AsBefore { w, message } => {
                    removed = true;
                    if !w.pasted.is_empty() {
                        let texts = w.pasted;
                        let told = Request::NotTyped { texts };
                        self.env(env).and_then(|e| e.dispatch(told));
                    }
                    self.send_with(message, w.steer, window, cx);
                }
                Next::Unknown(w) => {
                    removed = true;
                    let there = self.thread_there(&w);
                    self.outbox_back(w, there, Some(UNKNOWN.into()), window, cx);
                }
            }
        }
        if !sends.is_empty() {
            let (env, epoch) = (env.to_owned(), self.outbox.epoch(env));
            // Written down as tried before it leaves; connected, it goes even if that fails.
            self.outbox_store(Vec::new(), window, cx, move |app, _, window, cx| {
                if app.outbox.epoch(&env) == epoch {
                    for (out, pasted) in sends {
                        app.outbox_send(&env, out, pasted, window, cx);
                    }
                }
            });
        } else if removed {
            self.outbox_store(Vec::new(), window, cx, |_, _, _, _| {});
        }
        if removed {
            // Each removal lets the next of its box go.
            self.outbox_run(env, window, cx);
        }
        self.outbox_changed(cx);
    }

    fn outbox_send(
        &mut self,
        env: &str,
        out: Outgoing,
        pasted: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(e) = self.env(env) else {
            return;
        };
        if !pasted.is_empty() {
            e.dispatch(Request::NotTyped { texts: pasted });
        }
        let id = out.id.clone();
        let env = env.to_owned();
        let Some(rx) = e.dispatch(Request::SendMessage(out)) else {
            return;
        };
        cx.spawn_in(window, async move |this, cx| {
            let reply = rx.recv().await.ok();
            this.update_at(cx, |app, window, cx| {
                app.outbox_answered(&env, &id, reply, window, cx)
            })
            .ok();
        })
        .detach();
    }

    fn outbox_answered(
        &mut self,
        env: &str,
        id: &str,
        reply: Option<Reply>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // No answer: `disconnected` frees it, and it goes again.
        let Some(reply) = reply else {
            return;
        };
        let list = &mut self.outbox.list;
        let w = match &reply {
            Ok(_) => list.answered(id),
            Err(_) => list.refused(id),
        };
        let Some(w) = w else {
            return;
        };
        match reply {
            Ok(Response::Thread(t)) => self.outbox_started(&w, t, window, cx),
            Ok(_) => {}
            Err(e) => {
                let why = match w.message.to {
                    MessageTo::Thread(_) => format!("Message not sent: {e}"),
                    _ => format!("Could not start the thread: {e}"),
                };
                let there = self.thread_there(&w);
                self.outbox_back(w, there, Some(why), window, cx);
            }
        }
        self.outbox_store(Vec::new(), window, cx, |_, _, _, _| {});
        self.outbox_run(env, window, cx);
        self.outbox_changed(cx);
    }

    /// The first message of a new thread has made it.
    fn outbox_started(
        &mut self,
        w: &Waiting,
        t: Thread,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let u = &w.message;
        // As `send_with` shows it, for `started` to carry over to the thread.
        if self.draft.as_ref().is_some_and(|d| d.to() == u.to) {
            let shown = bunshn_protocol::with_attachments(&w.names(), &u.text);
            let shown = timeline::Item::message(Role::User, shown, timeline::now_ms());
            self.tl.items.push(shown);
        }
        self.started(u, t, window, cx);
    }

    fn thread_there(&self, w: &Waiting) -> bool {
        let thread = w.message.to.thread();
        thread.is_none_or(|id| self.threads.iter().any(|t| &t.id == id))
    }

    fn outbox_upload(
        &mut self,
        env: &str,
        id: String,
        to: MessageTo,
        file: HereFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (store, disk) = (self.unsent.store.clone(), file.id.clone());
        let read = cx.background_executor().spawn(async move {
            let store = store.ok_or_else(no_disk)?;
            store.read_waiting_file(&disk)
        });
        let (env, epoch) = (env.to_owned(), self.outbox.epoch(env));
        cx.spawn_in(window, async move |this, cx| {
            let bytes = read.await;
            let rx = this.update(cx, |app, _| {
                // The connection that this was for is gone.
                let e = app.env(&env).filter(|_| app.outbox.epoch(&env) == epoch)?;
                Some(match bytes {
                    Ok(bytes) => {
                        let name = file.name.clone();
                        Ok(e.dispatch(Request::Upload { to, name, bytes })?)
                    }
                    Err(_) => Err(format!("Attach {} again: it could not be read", file.name)),
                })
            });
            let Ok(Some(rx)) = rx else {
                return;
            };
            let reply = match rx {
                Ok(rx) => rx.recv().await.ok(),
                Err(why) => Some(Err(why)),
            };
            this.update_at(cx, |app, window, cx| {
                match reply {
                    Some(Ok(Response::Uploaded(up))) => {
                        app.outbox
                            .list
                            .uploaded(&id, &file.id, up, timeline::now_ms());
                        app.outbox_store(Vec::new(), window, cx, |_, _, _, _| {});
                    }
                    Some(Err(why)) => {
                        if let Some(w) = app.outbox.list.refused(&id) {
                            let there = app.thread_there(&w);
                            let why = format!("Message not sent: {why}");
                            app.outbox_back(w, there, Some(why), window, cx);
                        }
                    }
                    // The connection went.
                    _ => return,
                }
                app.outbox_run(&env, window, cx);
            })
            .ok();
        })
        .detach();
    }

    /// Take out what no longer has a thread to go to, or was written before it was settled.
    pub(crate) fn outbox_check(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        let outbox = &self.outbox.list;
        let thread = |w: &Waiting| {
            let id = w.message.to.thread()?;
            self.threads.iter().find(|t| &t.id == id)
        };
        let gone = |w: &Waiting| match &w.message.to {
            MessageTo::New(p) => !self.projects.iter().any(|x| &x.id == p),
            _ => thread(w).is_none(),
        };
        let settled = |w: &Waiting| {
            let t = thread(w).filter(|_| matches!(w.message.to, MessageTo::Thread(_)));
            let settled = t.is_some_and(|t| t.settled_at.is_some() || t.archived);
            w.open && outbox.is_free(w) && settled
        };
        let out: Vec<(String, bool)> = (outbox.list().iter())
            .filter(|w| w.env == env)
            .filter_map(|w| {
                let gone = gone(w);
                (gone || settled(w)).then(|| (w.id.clone(), gone))
            })
            .collect();
        if out.is_empty() {
            return;
        }
        for gone in [true, false] {
            let its = |w: &Waiting| out.contains(&(w.id.clone(), gone));
            for w in self.outbox.list.take_out(its) {
                let why = if gone { GONE } else { SETTLED };
                self.outbox_back(w, !gone, Some(why.into()), window, cx);
            }
        }
        self.outbox_store(Vec::new(), window, cx, |_, _, _, _| {});
        self.outbox_changed(cx);
    }

    /// The user removed a server.
    pub(crate) fn outbox_forget(&mut self, env: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.outbox.lost.remove(env);
        if !self.outbox.list.take_out(|w| w.env == env).is_empty() {
            self.outbox_store(Vec::new(), window, cx, |_, _, _, _| {});
        }
    }

    /// An older server has answered what went to it as before, or cannot any more.
    pub(crate) fn outbox_sent_before(
        &mut self,
        to: &MessageTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(env) = self.unsent_env(to).map(|e| e.cfg.id.clone()) {
            self.outbox.list.sent_before(&env, to);
            self.outbox_run(&env, window, cx);
        }
    }

    /// "Take back".
    fn take_back(&mut self, key: u64, window: &mut Window, cx: &mut Context<Self>) {
        let mut list = self.outbox.list.list().iter();
        let Some(id) = list.find(|w| hash(&w.id) == key).map(|w| w.id.clone()) else {
            return;
        };
        let Some(w) = self.outbox.list.take_back(&id) else {
            return;
        };
        let to = w.message.to.clone();
        self.outbox_back(w, true, None, window, cx);
        if let Some(b) = self.box_for(&to).cloned() {
            b.update(cx, |i, cx| i.focus(window, cx));
        }
        self.outbox_changed(cx);
    }

    /// Put a message, which the list no longer has, back into its box, after reading its files.
    fn outbox_back(
        &mut self,
        mut w: Waiting,
        mut there: bool,
        why: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.project_of(&w.to_box(there).to).is_none() {
            // Its project is gone too: to "No project", which each server has.
            let its = |p: &&Project| self.project_env.get(&p.id) == Some(&w.env);
            let mut all = self.projects.iter().filter(its);
            if let Some(p) = all.find(|p| p.main_thread().is_none()) {
                (w.message.to, w.message.setup) = (MessageTo::New(p.id.clone()), None);
                there = true;
            }
        }
        let to = w.to_box(there).to;
        let lost = self.project_of(&to).is_none();
        if let Some(why) = why {
            let why = match self.box_for(&to) {
                Some(_) => why,
                None if w.message.text.is_empty() => format!("{why} {}", w.names().join(", ")),
                None => format!("{why} \u{201c}{}\u{201d}", w.message.text),
            };
            // With its project gone, only the line still has the text.
            self.failed_in((!lost).then(|| to.clone()), why, window, cx);
        }
        if lost {
            return;
        }
        for text in &w.pasted {
            self.remember_paste(&to, text.clone());
        }
        if w.files.is_empty() {
            return self.put_message_back(w, there, Vec::new(), window, cx);
        }
        self.outbox.leaving.push(w.clone());
        let (store, files) = (self.unsent.store.clone(), w.files.clone());
        let read = cx.background_executor().spawn(async move {
            let keep = |f: &HereFile| store.as_ref()?.take_back(&f.id);
            files.iter().map(keep).collect::<Vec<_>>()
        });
        cx.spawn_in(window, async move |this, cx| {
            let kept = read.await;
            this.update_at(cx, |app, window, cx| {
                app.put_message_back(w, there, kept, window, cx)
            })
            .ok();
        })
        .detach();
    }

    /// `kept`: the new names on the disk of its files that only this device has.
    fn put_message_back(
        &mut self,
        w: Waiting,
        there: bool,
        kept: Vec<Option<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut u = w.to_box(there);
        for (f, disk) in w.files.iter().zip(kept) {
            match (disk, &f.up) {
                (Some(id), _) => self.load_file(here::File {
                    env: w.env.clone(),
                    to: u.to.clone(),
                    name: f.name.clone(),
                    size: f.size,
                    id,
                }),
                (None, Some((up, _))) => u.files.push(UnsentFile {
                    at: FileAt::Upload(up.clone()),
                    name: f.name.clone(),
                    size: f.size,
                }),
                (None, None) => {
                    let why = format!("Attach {} again: it could not be read", f.name);
                    self.failed_in(Some(u.to.clone()), why, window, cx);
                }
            }
        }
        self.put_back(u, window, cx);
        self.outbox.leaving.retain(|l| l.id != w.id);
        if self.env(&w.env).is_some_and(|e| e.connected()) {
            self.upload_waiting(&w.env, window, cx);
        }
        self.outbox_store(vec![w], window, cx, |_, _, _, _| {});
        cx.notify();
    }

    /// The messages that the chat of `to` shows at its end: all while its server is away, and the
    /// first one of a new thread until that is made.
    pub(crate) fn waiting_in(&self, to: &MessageTo) -> Vec<(u64, Mark)> {
        let there = self.there(to);
        if there && matches!(to, MessageTo::Thread(_)) {
            return Vec::new();
        }
        let mark = |w: &Waiting| match (there, self.outbox.list.is_free(w)) {
            (true, _) => Mark::Sends,
            (false, true) => Mark::Free,
            (false, false) => Mark::Tried,
        };
        let of = self.outbox.list.of(to);
        of.map(|w| (hash(&w.id), mark(w))).collect()
    }

    /// A message that waits: the user's bubble, dimmed, and what becomes of it.
    pub(crate) fn render_unsent(&self, key: u64, mark: Mark, cx: &mut Context<Self>) -> AnyElement {
        let mut list = self.outbox.list.list().iter();
        let Some(w) = list.find(|w| hash(&w.id) == key) else {
            return div().into_any_element();
        };
        let pal = palette(cx);
        let file = |name: String| {
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .max_w(px(280.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(10.))
                .border_1()
                .border_color(pal.border)
                .text_size(px(theme::text::SM))
                .child(icon("file").with_size(px(theme::glyph::MD)))
                .child(div().min_w_0().truncate().child(name))
        };
        let names = w.names();
        let text = &w.message.text;
        let bubble = div()
            .flex()
            .flex_col()
            .items_end()
            .gap(px(4.))
            .when(mark != Mark::Sends, |d| d.opacity(0.6))
            .when(!names.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .justify_end()
                        .gap(px(6.))
                        .children(names.into_iter().map(file)),
                )
            })
            .when(!text.is_empty(), |d| {
                d.child(
                    div()
                        .max_w(relative(0.85))
                        .px(px(14.))
                        .py(px(10.))
                        .rounded(px(16.))
                        .bg(pal.message_surface)
                        .children(crate::review::said(text, &pal, |parts| {
                            parts.iter().map(|p| p.clone().into_any_element()).collect()
                        })),
                )
            });
        let line = mark.words().map(|words| {
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(6.))
                .text_size(px(theme::text::SM))
                .text_color(pal.muted_fg)
                .child(icon("clock").with_size(px(theme::glyph::SM)))
                .child(
                    div()
                        .id(("waits", key as usize))
                        .role(gpui_kit::Role::Status)
                        .aria_label(words)
                        .child(words),
                )
                .when(mark == Mark::Free, |d| {
                    d.child(
                        Button::new(("take-back", key as usize))
                            .debug_selector(|| "take-back".into())
                            .ghost()
                            .xsmall()
                            .label("Take back")
                            .text_color(pal.primary)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                app.take_back(key, window, cx)
                            })),
                    )
                })
        });
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(bubble)
            .children(line)
            .into_any_element()
    }

    /// Whether the line about the lost connection is above the message box.
    pub(crate) fn says_no_connection(&self) -> bool {
        self.outbox.lost.contains(&self.current_env().cfg.id)
    }

    /// That line.
    pub(crate) fn render_no_connection(&self, seat: &Seat, cx: &App) -> Option<AnyElement> {
        if *seat != Seat::Main || !self.says_no_connection() {
            return None;
        }
        let pal = palette(cx);
        let env = self.current_env();
        let name = env.cfg.name.clone();
        let why = match &env.status {
            crate::net::Status::Disconnected(why) => Some(why.clone()),
            _ => None,
        };
        let label = format!("No connection to {name}. Trying again.");
        Some(
            div()
                .id("no-connection")
                .debug_selector(|| "no-connection".into())
                .role(gpui_kit::Role::Status)
                .aria_label(label)
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(14.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(pal.card)
                .border_1()
                .border_color(pal.warning_fg)
                .text_size(px(theme::text::MD))
                .child(
                    icon("wifi-off")
                        .with_size(px(theme::glyph::MD))
                        .text_color(pal.warning_fg),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .min_w_0()
                        .child("No connection to\u{a0}")
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                        .child(". Trying again."),
                )
                .when_some(why, |d, why| d.tooltip(crate::panel::tip(why)))
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use async_channel::{Receiver, Sender};
    use bunshn_client::outbox::Outbox;
    use bunshn_protocol::{EphemeralEvent, Event, ThreadId, Unsent};
    use bunshn_protocol::{FileAt, MessageTo, Outgoing, Request, Response, Shows};
    use gpui_kit::{AppContext as _, Entity, TestAppContext, VisualTestContext};

    use super::{BunshnApp, Mark, reads};
    use crate::drawn::{app, connect, folder, kill, start};
    use crate::net::{Cmd, NetEvent, Reply, Status};
    use crate::settings::ChatDetail;

    #[core::prelude::v1::test]
    fn the_server_is_told_how_the_chat_is_read() {
        let shows = |d| reads(d, false).shows;
        assert_eq!(shows(ChatDetail::ShowAll), Shows::All);
        assert_eq!(shows(ChatDetail::Summarised), Shows::Summarised);
        assert_eq!(shows(ChatDetail::Minimal), Shows::Minimal);
        assert!(reads(ChatDetail::Minimal, true).aloud);
    }

    fn t1() -> MessageTo {
        MessageTo::Thread(ThreadId("t1".into()))
    }

    fn hear(app: &Entity<BunshnApp>, ev: NetEvent, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.apply(env, ev, window, cx);
        });
        cx.run_until_parked();
    }

    /// Connected to a server that keeps the numbers of messages.
    fn up(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        connect(app, Vec::new(), cx);
        let takes = EphemeralEvent::TakesMessages { days: 30 };
        hear(app, NetEvent::Ephemeral(takes), cx);
    }

    fn down(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
        let status = Status::Disconnected("cable".into());
        hear(app, NetEvent::Status(status), cx);
    }

    fn write(app: &Entity<BunshnApp>, text: &str, cx: &mut VisualTestContext) {
        app.update_in(cx, |app, window, cx| {
            app.input
                .update(cx, |i, cx| i.set_value(text.to_owned(), window, cx));
        });
    }

    fn send(app: &Entity<BunshnApp>, text: &str, cx: &mut VisualTestContext) {
        write(app, text, cx);
        app.update_in(cx, |app, window, cx| app.send(window, cx));
        cx.run_until_parked();
    }

    fn typed(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> String {
        app.read_with(cx, |app, cx| app.input.read(cx).value().to_string())
    }

    fn kept(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Vec<String> {
        app.read_with(cx, |app, _| {
            let list = app.outbox.list.list().iter();
            list.map(|w| w.message.text.clone()).collect()
        })
    }

    /// The requests since the last look, each with the way to answer it.
    fn asked(cmds: &Receiver<Cmd>) -> Vec<(Request, Sender<Reply>)> {
        let all = std::iter::from_fn(|| cmds.try_recv().ok());
        all.map(|c| (c.req, c.reply)).collect()
    }

    /// The messages among them. The rest are never answered.
    fn messages(cmds: &Receiver<Cmd>) -> Vec<(Outgoing, Sender<Reply>)> {
        let mut out = Vec::new();
        for (req, reply) in asked(cmds) {
            match req {
                Request::SendMessage(m) => out.push((m, reply)),
                _ => std::mem::forget(reply),
            }
        }
        out
    }

    fn texts(sent: &[(Outgoing, Sender<Reply>)]) -> Vec<&str> {
        sent.iter().map(|(m, _)| m.message.text.as_str()).collect()
    }

    fn answer(reply: &Sender<Reply>, with: Reply, cx: &mut VisualTestContext) {
        reply.try_send(with).unwrap();
        cx.run_until_parked();
    }

    fn marks(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Vec<Mark> {
        app.read_with(cx, |app, _| {
            app.waiting_in(&t1()).into_iter().map(|(_, m)| m).collect()
        })
    }

    /// With a `Root`, which shows notices.
    fn rooted(cx: &mut TestAppContext) -> (Entity<BunshnApp>, &mut VisualTestContext) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::theme::install(&Default::default(), cx);
        });
        let (net, closed) = async_channel::unbounded();
        drop(closed);
        let mut made = None;
        let (_, cx) = cx.add_window_view(|window, cx| {
            let dir = std::env::temp_dir().join("bunshn-no-such-folder");
            let app = cx.new(|cx| BunshnApp::new(net, dir, Default::default(), window, cx));
            made = Some(app.clone());
            gpui_kit::component::Root::new(app, window, cx)
        });
        (made.unwrap(), cx)
    }

    /// An app with its data in `dir`, connected once and then cut off.
    fn away(app: &Entity<BunshnApp>, dir: &Path, cx: &mut VisualTestContext) -> Receiver<Cmd> {
        let cmds = start(app, dir, cx);
        up(app, cx);
        down(app, cx);
        let _ = messages(&cmds);
        cmds
    }

    #[gpui_kit::test]
    fn a_message_outlives_the_app_and_goes_in_order(cx: &mut TestAppContext) {
        let dir = folder("outbox-kept");
        {
            let (app, cx) = app(cx);
            let cmds = away(&app, &dir, cx);
            send(&app, "one", cx);
            send(&app, "two", cx);
            assert_eq!(typed(&app, cx), "");
            assert_eq!(marks(&app, cx), [Mark::Free, Mark::Free]);
            assert!(messages(&cmds).is_empty());
            kill(&app, cx);
        }
        let (app, cx) = app(cx);
        let cmds = start(&app, &dir, cx);
        assert_eq!(kept(&app, cx), ["one", "two"]);
        up(&app, cx);
        let first = messages(&cmds);
        assert_eq!(texts(&first), ["one"]);
        answer(&first[0].1, Ok(Response::Ok), cx);
        assert_eq!(texts(&messages(&cmds)), ["two"]);
        assert_eq!(kept(&app, cx), ["two"]);
    }

    #[gpui_kit::test]
    fn another_server_that_connects_holds_none_up(cx: &mut TestAppContext) {
        let dir = folder("outbox-other");
        let (app, cx) = app(cx);
        let cmds = away(&app, &dir, cx);
        send(&app, "one", cx);
        connect(&app, Vec::new(), cx);
        app.update_in(cx, |app, window, cx| {
            let env = app.envs[0].cfg.id.clone();
            let takes = EphemeralEvent::TakesMessages { days: 30 };
            app.apply(env, NetEvent::Ephemeral(takes), window, cx);
            // While the list is written.
            app.outbox_connected("other");
        });
        cx.run_until_parked();
        assert_eq!(texts(&messages(&cmds)), ["one"]);
    }

    #[gpui_kit::test]
    fn a_lost_answer_sends_the_same_number(cx: &mut TestAppContext) {
        let dir = folder("outbox-lost");
        let first = {
            let (app, cx) = app(cx);
            let cmds = start(&app, &dir, cx);
            up(&app, cx);
            send(&app, "once", cx);
            let sent = messages(&cmds);
            assert_eq!(texts(&sent), ["once"]);
            drop(sent[0].1.clone());
            down(&app, cx);
            assert_eq!(marks(&app, cx), [Mark::Tried]);
            kill(&app, cx);
            sent[0].0.id.clone()
        };
        let (app, cx) = app(cx);
        let cmds = start(&app, &dir, cx);
        up(&app, cx);
        let again = messages(&cmds);
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].0.id, first);
    }

    #[gpui_kit::test]
    fn one_taken_back_comes_before_what_is_typed(cx: &mut TestAppContext) {
        let dir = folder("outbox-back");
        let (app, cx) = app(cx);
        let _cmds = away(&app, &dir, cx);
        send(&app, "first", cx);
        write(&app, "since", cx);
        app.update_in(cx, |app, window, cx| {
            let key = app.waiting_in(&t1())[0].0;
            app.take_back(key, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(typed(&app, cx), "first\nsince");
        assert!(kept(&app, cx).is_empty());
    }

    #[gpui_kit::test]
    fn an_older_server_gets_it_as_before(cx: &mut TestAppContext) {
        let dir = folder("outbox-old");
        let (app, cx) = rooted(cx);
        // Written while nobody knows what the server takes.
        let cmds = start(&app, &dir, cx);
        connect(&app, Vec::new(), cx);
        down(&app, cx);
        app.update(cx, |app, _| app.outbox.list = Outbox::default());
        let _ = messages(&cmds);
        send(&app, "early", cx);
        send(&app, "next", cx);
        assert_eq!(kept(&app, cx), ["early", "next"]);
        connect(&app, Vec::new(), cx);
        hear(&app, NetEvent::Heard, cx);
        let sent = |cmds: &Receiver<Cmd>| {
            let mut all = Vec::new();
            for (req, reply) in asked(cmds) {
                match req {
                    Request::SendMessage(_) => panic!("not to an older one"),
                    Request::SendPrompt { text, .. }
                    | Request::QueuePrompt { text, .. }
                    | Request::SteerPrompt { text, .. } => all.push((text, reply)),
                    _ => std::mem::forget(reply),
                }
            }
            all
        };
        // One at a time: two at once to an idle thread, and the second is refused.
        for text in ["early", "next"] {
            let now = sent(&cmds);
            assert_eq!(now.len(), 1);
            assert_eq!(now[0].0, text);
            answer(&now[0].1, Ok(Response::Ok), cx);
        }
        assert!(kept(&app, cx).is_empty());
        send(&app, "late", cx);
        let late = sent(&cmds);
        assert_eq!(late[0].0, "late");
        assert!(kept(&app, cx).is_empty());
    }

    #[gpui_kit::test]
    fn a_refused_one_goes_to_the_box_without_overwriting(cx: &mut TestAppContext) {
        let dir = folder("outbox-refused");
        let (app, cx) = rooted(cx);
        let cmds = start(&app, &dir, cx);
        up(&app, cx);
        send(&app, "old", cx);
        let sent = messages(&cmds);
        write(&app, "new", cx);
        answer(&sent[0].1, Err("no".into()), cx);
        assert_eq!(typed(&app, cx), "old\nnew");
        assert!(kept(&app, cx).is_empty());
    }

    #[gpui_kit::test]
    fn several_go_back_in_order_also_from_a_project_that_is_gone(cx: &mut TestAppContext) {
        let dir = folder("outbox-several");
        {
            let (app, cx) = rooted(cx);
            let _cmds = away(&app, &dir, cx);
            send(&app, "1", cx);
            send(&app, "2", cx);
            let none = MessageTo::New(bunshn_protocol::ProjectId("none".into()));
            app.update(cx, |app, _| {
                let mut p = app.projects[0].clone();
                p.id = bunshn_protocol::ProjectId("none".into());
                p.default_thread_id = ThreadId(String::new());
                app.project_env
                    .insert(p.id.clone(), app.envs[0].cfg.id.clone());
                app.projects.push(p);
            });
            let project_id = bunshn_protocol::ProjectId("p".into());
            hear(
                &app,
                NetEvent::Event(Event::ProjectRemoved { project_id }),
                cx,
            );
            assert!(kept(&app, cx).is_empty());
            app.read_with(cx, |app, cx| assert_eq!(app.typed(&none, cx).text, "1\n2"));
        }
    }

    #[gpui_kit::test]
    fn one_of_a_deleted_thread_goes_to_a_new_one(cx: &mut TestAppContext) {
        let dir = folder("outbox-gone");
        let (app, cx) = rooted(cx);
        let _cmds = away(&app, &dir, cx);
        send(&app, "for it", cx);
        let thread_id = ThreadId("t1".into());
        let deleted = Event::ThreadDeleted { thread_id };
        hear(&app, NetEvent::Event(deleted), cx);
        assert!(kept(&app, cx).is_empty());
        let new = MessageTo::New(bunshn_protocol::ProjectId("p".into()));
        app.read_with(cx, |app, cx| {
            let there: Unsent = app.typed(&new, cx);
            assert_eq!(there.text, "for it");
        });
    }

    #[gpui_kit::test]
    fn a_file_waits_with_its_message(cx: &mut TestAppContext) {
        let dir = folder("outbox-file");
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("notes.txt");
        std::fs::write(&file, "made up").unwrap();
        {
            let (app, cx) = app(cx);
            let _cmds = away(&app, &dir, cx);
            app.update_in(cx, |app, window, cx| {
                app.attach_paths(&t1(), std::slice::from_ref(&file), window, cx)
            });
            cx.run_until_parked();
            send(&app, "read this", cx);
            app.read_with(cx, |app, _| {
                assert_eq!(app.outbox.list.list()[0].names(), ["notes.txt"]);
                assert!(!app.has_attached(&t1()));
            });
            // Taken back and sent again, it still has its file.
            app.update_in(cx, |app, window, cx| {
                let key = app.waiting_in(&t1())[0].0;
                app.take_back(key, window, cx);
            });
            cx.run_until_parked();
            assert!(app.read_with(cx, |app, _| app.has_attached(&t1())));
            send(&app, "read this", cx);
            assert_eq!(kept(&app, cx), ["read this"]);
            kill(&app, cx);
        }
        let (app, cx) = app(cx);
        let cmds = start(&app, &dir, cx);
        up(&app, cx);
        let upload = asked(&cmds).into_iter().find_map(|(req, reply)| match req {
            Request::Upload { bytes, .. } => Some((bytes, reply)),
            _ => {
                std::mem::forget(reply);
                None
            }
        });
        let (bytes, reply) = upload.expect("the file goes first");
        assert_eq!(bytes, b"made up");
        answer(&reply, Ok(Response::Uploaded("up1".into())), cx);
        let sent = messages(&cmds);
        assert_eq!(texts(&sent), ["read this"]);
        assert_eq!(sent[0].0.message.files[0].at, FileAt::Upload("up1".into()));
    }
}
