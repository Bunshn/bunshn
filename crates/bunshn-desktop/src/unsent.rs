//! What is typed or attached but not sent, for every message box. The server keeps it, so it survives a
//! restart and can be finished on another device (`bunshn_client::unsent`); what changed is sent
//! every second.

use std::collections::{HashMap, HashSet};
use std::{path::Path, sync::Arc};

use async_channel::Receiver;
use bunshn_client::here::{Here, Opened, Store, Text};
use bunshn_client::review::{Comment, join, split};
use bunshn_client::unsent::{Saved, all, answers_in, both, unattached};
use bunshn_protocol::{
    MessageTo, ProjectId, ThreadId, ThreadSetup, ThreadStatus, Unsent, UnsentFile,
};
use gpui_kit::component::{WindowExt as _, input::TextareaState, notification::Notification};
use gpui_kit::{App, Context, Entity, Window};

use crate::msgbox::Seat;
use crate::{BunshnApp, dictate::Dictation, env, git::WsDraft, net::Reply};

#[derive(Default)]
pub(crate) struct UnsentState {
    /// Who the main message box writes to.
    pub to: Option<MessageTo>,
    /// What was typed for the threads that have no message box now.
    pub texts: HashMap<MessageTo, Unsent>,
    pub saved: Saved,
    /// The answers to the saves, for quitting to wait for.
    replies: Vec<Receiver<Reply>>,
    /// What no server has yet, on this computer's disk; `None` if another copy of the app has it.
    pub store: Option<Arc<Store>>,
    /// The last list it was given, and how many there were.
    written: (Here, u64),
    /// Whose server is to have what the last run left, until its threads are known.
    homes: HashMap<MessageTo, env::EnvId>,
    /// Something the last run left could not be read: said in a notice at the next render.
    pub note: Option<String>,
}

/// A list for the disk, with its number, and the files that go once it is there.
struct ToWrite {
    store: Arc<Store>,
    version: u64,
    here: Here,
    gone: Vec<String>,
}

impl ToWrite {
    fn write(&self) {
        self.store.write(self.version, &self.here, &self.gone);
    }
}

/// A message for a thread that exists: `text` as one that was sent, which may name files.
pub(crate) fn message(id: ThreadId, text: String) -> Unsent {
    let (text, files) = unattached(&text);
    Unsent {
        text,
        files,
        ..Unsent::nothing(MessageTo::Thread(id))
    }
}

impl BunshnApp {
    /// The message box that writes to `to`: the main one, or a sub-thread's in the side panel.
    pub(crate) fn box_for(&self, to: &MessageTo) -> Option<&Entity<TextareaState>> {
        Some(&self.msg_box(&self.seat_of(to)?)?.input)
    }

    /// What is typed and attached for a thread, on screen or not.
    pub(crate) fn typed(&self, to: &MessageTo, cx: &App) -> Unsent {
        Self::whole(self.in_box(to, cx))
    }

    /// [`Self::typed`], with the comment that is being written: what a crash may not lose.
    fn typed_all(&self, to: &MessageTo, cx: &App) -> Unsent {
        Self::whole(self.in_box_with(to, &self.review.with_draft(to, cx), cx))
    }

    fn whole(u: Unsent) -> Unsent {
        match u.is_empty() {
            true => Unsent::nothing(u.to),
            false => u,
        }
    }

    /// [`Self::typed`], with the setup also while there is only a file that no server has yet.
    fn in_box(&self, to: &MessageTo, cx: &App) -> Unsent {
        self.in_box_with(to, self.review.of(to), cx)
    }

    fn in_box_with(&self, to: &MessageTo, comments: &[Comment], cx: &App) -> Unsent {
        let files = self.files(to);
        let Some(b) = self.box_for(to) else {
            let left = self.unsent.texts.get(to).cloned();
            let left = left.unwrap_or_else(|| Unsent::nothing(to.clone()));
            return Unsent { files, ..left };
        };
        // Comments on lines are a part of the message.
        let text = join(&b.read(cx).value(), comments);
        let some = !text.is_empty() || self.has_attached(to);
        let main = self.unsent.to.as_ref() == Some(to) && some;
        Unsent {
            to: to.clone(),
            text,
            setup: main.then(|| self.setup()).flatten(),
            files,
        }
    }

    /// What the open thread will start with, while that can still be chosen here.
    pub(crate) fn setup(&self) -> Option<ThreadSetup> {
        let v = self.cview()?;
        let worktree = self.new_worktree();
        (v.draft || worktree).then(|| ThreadSetup {
            provider: v.provider,
            model: v.model,
            permission_mode: v.mode,
            effort: self.effort_now(&Seat::Main),
            worktree,
            base: self.ws.base.clone(),
        })
    }

    /// Show the choices saved with the text of the open message box.
    pub(crate) fn put_setup(&mut self, u: &Unsent, window: &mut Window, cx: &mut Context<Self>) {
        if !u.is_empty() || self.has_attached(&u.to) {
            let s = u.setup.as_ref();
            if let (Some(d), Some(s)) = (&mut self.draft, s) {
                // The switch is not saved with the text: on only where this computer knows it.
                d.extra = self.settings.draft_extras.contains(&u.to);
                (d.provider, d.mode, d.effort) = (s.provider, s.permission_mode, s.effort);
                d.model.clone_from(&s.model);
            }
            self.ws = s.map_or_else(WsDraft::default, |s| WsDraft {
                new_worktree: s.worktree,
                base: s.base.clone(),
            });
            if self.ws.new_worktree {
                self.fetch_branches(window, cx);
            }
        }
        self.sync_selects(window, cx);
    }

    /// Put a text and its files in their message box, or aside until that opens.
    pub(crate) fn put_typed(&mut self, u: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        self.put_files(&u.to, u.files.clone());
        if let MessageTo::Answer(_, id) = &u.to {
            self.fill_card(id, &answers_in(&u), window, cx);
        }
        let Some(b) = self.box_for(&u.to).cloned() else {
            self.review.put(&u.to, Vec::new());
            self.unsent.texts.insert(u.to.clone(), u);
            return;
        };
        self.unsent.texts.remove(&u.to);
        let (text, comments) = split(&u.text);
        self.review.put(&u.to, comments);
        // An open completion popup points into the old text.
        if let Some(seat) = self.seat_of(&u.to)
            && let Some(b) = self.msg_box_mut(&seat)
        {
            b.complete = None;
        }
        b.update(cx, |i, cx| {
            let end = text.len();
            i.set_value(text, window, cx);
            i.set_selected_range(end..end, cx);
        });
    }

    fn put(&mut self, u: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        if self.unsent.to.as_ref() == Some(&u.to) {
            self.put_setup(&u, window, cx);
        }
        self.put_typed(u, window, cx);
        cx.notify();
    }

    /// Turn the main message box to another thread: each keeps what was typed for it. Returns what
    /// is in it then, or `None` while dictating, when the open thread must stay: the words go into
    /// this box at the end.
    pub(crate) fn write_to(
        &mut self,
        to: MessageTo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Unsent> {
        let next = self.in_box(&to, cx);
        if self.unsent.to.as_ref() == Some(&to) {
            return Some(next);
        }
        if self.dictating_main() {
            let note = Notification::info("Finish dictating to change thread");
            window.push_notification(note.id::<Dictation>(), cx);
            return None;
        }
        // A panel's recording goes with its thread to the main box.
        if self.dictating()
            && matches!((&self.dictation.seat, &to), (Seat::Panel(a), MessageTo::Thread(b)) if a == b)
        {
            self.dictation.seat = Seat::Main;
        }
        // A comment that is being written stays with its thread.
        self.keep_comment(cx);
        let left = self.unsent.to.as_ref().map(|old| self.in_box(old, cx));
        self.unsent.to = Some(to);
        for u in left.into_iter().chain([next.clone()]) {
            self.put_typed(u, window, cx);
        }
        Some(next)
    }

    /// The text of the main message box goes to `to` instead, after what was left there.
    pub(crate) fn readdress(&mut self, to: MessageTo, window: &mut Window, cx: &mut Context<Self>) {
        let there = self.typed(&to, cx);
        self.keep_comment(cx);
        if let Some(old) = self.unsent.to.clone().filter(|old| *old != to) {
            self.move_attached(&old, &to, window, cx);
            for text in self.pasted.remove(&old).unwrap_or_default() {
                self.remember_paste(&to, text);
            }
            for text in self.came.remove(&old).unwrap_or_default() {
                self.came_back(&to, &text);
            }
            self.settings.draft_extras.retain(|t| *t != old);
        }
        let old = self.unsent.to.replace(to);
        if let Some(old) = old.filter(|old| *old != there.to) {
            let comments = self.review.of(&old).to_vec();
            self.review.put(&old, Vec::new());
            self.review.put(&there.to, comments);
            self.unsent.texts.insert(old.clone(), Unsent::nothing(old));
            if !there.is_empty() {
                self.restore(there, window, cx);
            }
        }
    }

    /// Put a text that was not sent back into its box, before anything typed since. If that box is
    /// not on screen, a notification says so.
    pub(crate) fn restore(&mut self, lost: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        if self.box_for(&lost.to).is_none() {
            let what = match lost.text.as_str() {
                "" => crate::attach::names(&lost.files),
                text => text.to_owned(),
            };
            let note = Notification::error(format!("Prompt not sent: {what}"));
            window.push_notification(note, cx);
        }
        self.put_back(lost, window, cx);
    }

    /// [`Self::restore`], where the user knows already.
    pub(crate) fn put_back(&mut self, lost: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        let now = self.typed(&lost.to, cx);
        let u = Unsent {
            text: both(&lost.text, &now.text),
            setup: now.setup.or(lost.setup),
            files: all(&lost.files, &now.files),
            to: lost.to,
        };
        self.put(u, window, cx);
    }

    /// Put more into a message box, after what is typed there.
    pub(crate) fn add_typed(
        &mut self,
        to: &MessageTo,
        text: &str,
        files: &[UnsentFile],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = self.typed(to, cx);
        let u = Unsent {
            text: both(&now.text, text),
            files: all(&now.files, files),
            ..now
        };
        self.put(u, window, cx);
        self.save_unsent(cx);
    }

    /// Every message box that was open or has a text.
    pub(crate) fn boxes(&self) -> HashSet<MessageTo> {
        let u = &self.unsent;
        let panel = self.kids.boxes.keys().cloned().map(MessageTo::Thread);
        let texts = u.texts.keys().cloned();
        let files = self.boxes_with_files().cloned();
        panel
            .chain(texts)
            .chain(files)
            .chain(u.to.clone())
            .collect()
    }

    /// The project of the thread a box writes to; `None` when that is gone.
    pub(crate) fn project_of(&self, to: &MessageTo) -> Option<&ProjectId> {
        let MessageTo::New(id) = to else {
            let t = self.threads.iter().find(|t| Some(&t.id) == to.thread())?;
            return Some(&t.project_id);
        };
        self.projects.iter().map(|p| &p.id).find(|p| *p == id)
    }

    /// Whose server keeps a box's text.
    pub(crate) fn unsent_env(&self, to: &MessageTo) -> Option<&env::Env> {
        Some(self.env_of_project(self.project_of(to)?))
    }

    /// Take up what the last run had not given to a server (`bunshn_client::here`). It waits for
    /// the connect, which settles it with what is there (`unsent_listed`).
    pub(crate) fn load_unsent(&mut self, data_dir: &Path) {
        let Opened { store, here, note } = Store::open(data_dir);
        self.unsent.store = store.map(Arc::new);
        self.load_edits();
        self.unsent.note = note;
        for t in &here.texts {
            let to = &t.now.to;
            self.unsent.homes.insert(to.clone(), t.env.clone());
            self.unsent.saved.restore(t.had.clone());
            self.put_files(to, t.now.files.clone());
            self.unsent.texts.insert(to.clone(), t.now.clone());
            self.came_back(to, &t.now.text);
        }
        for f in &here.files {
            self.unsent.homes.insert(f.to.clone(), f.env.clone());
            self.load_file(f.clone());
        }
        self.unsent.written.0 = here;
        self.load_outbox();
    }

    /// What this computer has to keep itself. `leaving`: also what is on its way to a server.
    fn only_here(&self, leaving: bool, cx: &App) -> Here {
        let mut here = Here::default();
        let mut boxes: Vec<_> = self.boxes().into_iter().collect();
        // Always in the same order, so that the same is not written twice.
        boxes.sort_by_cached_key(|to| format!("{to:?}"));
        for to in boxes {
            let live = self.unsent_env(&to);
            let env = live.or_else(|| self.env(self.unsent.homes.get(&to)?));
            let Some(env) = env else {
                continue;
            };
            here.files.extend(self.files_here(&to, &env.cfg.id));
            let now = self.typed_all(&to, cx);
            // What is on the disk stays there until the server says that it has it.
            let listed = |t: &Text| t.now.to == to;
            let listed = self.unsent.written.0.texts.iter().any(listed);
            let away = leaving || listed || !env.connected() || self.just_uploaded(&to);
            if let Some((now, had)) = self.unsent.saved.keep(now, away) {
                let env = env.cfg.id.clone();
                here.texts.push(Text { env, now, had });
            }
        }
        here
    }

    /// The list for the disk, if it is not there yet.
    fn unwritten(&mut self, leaving: bool, cx: &App) -> Option<ToWrite> {
        let store = self.unsent.store.clone()?;
        let here = self.only_here(leaving, cx);
        for to in self.boxes() {
            if !here.texts.iter().any(|t| t.now.to == to) {
                self.text_arrived(&to);
            }
        }
        let gone = self.files_gone(&here.files);
        let (last, version) = &mut self.unsent.written;
        // The last one may still be on its way to the disk, which the end of the app ends.
        let same = here == *last && gone.is_empty() && !leaving;
        if same && !store.failed() {
            return None;
        }
        last.clone_from(&here);
        *version += 1;
        Some(ToWrite {
            store,
            version: *version,
            here,
            gone,
        })
    }

    /// The write of all that is in the boxes now, also what is on its way to a server.
    pub(crate) fn unsent_write(&mut self, cx: &App) -> Option<impl FnOnce() + Send + use<>> {
        let write = self.unwritten(true, cx)?;
        Some(move || write.write())
    }

    /// Send each text that its server does not have yet, and keep here what it cannot have now.
    pub(crate) fn save_unsent(&mut self, cx: &App) {
        // A message that was just written is not on the disk yet: nothing lets go of it.
        if self.outbox.storing > 0 {
            return;
        }
        if let Some(w) = self.unwritten(false, cx) {
            let write = async move { w.write() };
            cx.background_executor().spawn(write).detach();
        }
        let waiting = |r: &Receiver<Reply>| r.is_empty() && !r.is_closed();
        self.unsent.replies.retain(waiting);
        // A box that was emptied: what is typed there next is the user's.
        let emptied = |to: &&MessageTo| self.typed(to, cx).text.is_empty();
        let gone: Vec<MessageTo> = self.came.keys().filter(emptied).cloned().collect();
        gone.iter().for_each(|to| drop(self.came.remove(to)));
        for to in self.boxes() {
            if !self.unsent_env(&to).is_some_and(|e| e.connected()) {
                continue;
            }
            let now = self.typed_all(&to, cx);
            if let Some(req) = self.unsent.saved.save(now) {
                let reply = self.unsent_env(&to).and_then(|e| e.dispatch(req));
                self.unsent.replies.extend(reply);
            }
        }
    }

    /// Save at quit; done once the servers have everything.
    pub(crate) fn save_unsent_at_quit(&mut self, cx: &App) -> impl Future<Output = ()> + use<> {
        self.keep_comment(cx);
        self.outbox_write_now();
        if let Some(write) = self.edits_to_write(cx) {
            write();
        }
        self.save_unsent(cx);
        // At once: there is not always time for the servers to answer.
        let left = self.unwritten(true, cx).map(|mut w| {
            w.write();
            let away = |t: &Text| !self.env(&t.env).is_some_and(|e| e.connected());
            w.here.texts.retain(away);
            w.version += 1;
            w
        });
        let mut replies = std::mem::take(&mut self.unsent.replies);
        for (env, _, _, req) in self.unsaved_pads() {
            replies.extend(self.env(&env).and_then(|e| e.dispatch(req)));
        }
        async move {
            let mut all = true;
            for reply in replies {
                all &= matches!(reply.recv().await, Ok(Ok(_)));
            }
            // They have it, and may change it before the next start.
            if let Some(w) = left.filter(|_| all) {
                w.write();
            }
        }
    }

    /// A server has a new text for a message box, from this app or another. `apart`: said at a
    /// connect.
    pub(crate) fn unsent_changed(
        &mut self,
        theirs: Unsent,
        apart: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let now = self.typed_all(&theirs.to, cx);
        let text = theirs.text.clone();
        if let Some(mut u) = self.unsent.saved.arrived(&now, theirs, apart) {
            self.came_back(&u.to, &text);
            u.text = self.review.leave_out_draft(&u.to, u.text, cx);
            let card = match &u.to {
                MessageTo::Answer(_, id) => self.has_question(id),
                _ => false,
            };
            self.put(u, window, cx);
            // The user has not seen yet what Submit would send now.
            if card {
                self.moved(cx);
            }
        }
    }

    /// Every text a server has, at each connect.
    pub(crate) fn unsent_listed(
        &mut self,
        env_id: &str,
        list: Vec<Unsent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let its = |to: &MessageTo| self.unsent_env(to).is_some_and(|e| e.cfg.id == env_id);
        for theirs in self.unsent.saved.listed(list, its) {
            self.unsent_changed(theirs, true, window, cx);
        }
        // Its threads are known now: what the last run left for others has nowhere to go.
        let homes = std::mem::take(&mut self.unsent.homes);
        for (to, env) in homes {
            if env != env_id {
                self.unsent.homes.insert(to, env);
            } else if self.project_of(&to).is_none() {
                self.unsent.texts.remove(&to);
                self.drop_files(&to);
            }
        }
        // Answered while this app was away.
        let asks = |t: &ThreadId| {
            let t = self.threads.iter().find(|x| x.id == *t);
            t.is_none_or(|t| t.status == ThreadStatus::NeedsYou)
        };
        (self.unsent.texts).retain(|to, _| !matches!(to, MessageTo::Answer(t, _) if !asks(t)));
    }
}
