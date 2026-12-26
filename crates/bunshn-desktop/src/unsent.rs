//! What is typed but not sent, for every message box. The server keeps it, so it survives a
//! restart and can be finished on another device (`bunshn_client::unsent`); what changed is sent
//! every second.

use std::collections::{HashMap, HashSet};

use async_channel::Receiver;
use bunshn_client::unsent::{Saved, all, both};
use bunshn_protocol::{Attachment, MessageTo, ProjectId, ThreadId, ThreadSetup, Unsent};
use gpui_kit::component::{WindowExt as _, input::TextareaState, notification::Notification};
use gpui_kit::{App, Context, Entity, Window};

use crate::{
    BunshnApp,
    attach::{Thumbs, Upload},
    dictate::Dictation,
    env,
    git::WsDraft,
    net::Reply,
};

#[derive(Default)]
pub(crate) struct UnsentState {
    /// Who the main message box writes to.
    pub to: Option<MessageTo>,
    /// What was typed for the threads that have no message box now.
    pub texts: HashMap<MessageTo, Unsent>,
    /// What is attached in the message boxes that are open.
    pub files: HashMap<MessageTo, Vec<Attachment>>,
    pub uploads: Vec<Upload>,
    /// How many uploads there were, to tell them apart.
    pub uploaded: u64,
    pub thumbs: Thumbs,
    pub saved: Saved,
    /// The answers to the saves, for quitting to wait for.
    replies: Vec<Receiver<Reply>>,
}

/// What a message says: its text and attachments.
pub(crate) type Words = (String, Vec<Attachment>);

/// A message for a thread that exists.
pub(crate) fn message(id: ThreadId, (text, attachments): Words) -> Unsent {
    Unsent {
        text,
        attachments,
        ..Unsent::nothing(MessageTo::Thread(id))
    }
}

impl BunshnApp {
    /// The message box that writes to `to`: the main one, or a sub-thread's in the side panel.
    fn box_for(&self, to: &MessageTo) -> Option<&Entity<TextareaState>> {
        match to {
            _ if self.unsent.to.as_ref() == Some(to) => Some(&self.input),
            MessageTo::Thread(id) => self.kids.inputs.get(id),
            _ => None,
        }
    }

    /// What is typed for a thread, on screen or not.
    pub(crate) fn typed(&self, to: &MessageTo, cx: &App) -> Unsent {
        let Some(b) = self.box_for(to) else {
            let left = self.unsent.texts.get(to).cloned();
            return left.unwrap_or_else(|| Unsent::nothing(to.clone()));
        };
        let text = b.read(cx).value().to_string();
        let attachments = self.unsent.files.get(to).cloned().unwrap_or_default();
        let empty = text.is_empty() && attachments.is_empty();
        let main = self.unsent.to.as_ref() == Some(to) && !empty;
        Unsent {
            to: to.clone(),
            text,
            setup: main.then(|| self.setup()).flatten(),
            attachments,
        }
    }

    /// Change what is attached in a message box, open or not.
    pub(crate) fn edit_attached(
        &mut self,
        to: &MessageTo,
        change: impl FnOnce(&mut Vec<Attachment>),
        cx: &App,
    ) {
        let mut u = self.typed(to, cx);
        change(&mut u.attachments);
        if self.box_for(to).is_some() {
            self.unsent.files.insert(to.clone(), u.attachments);
        } else {
            self.unsent.texts.insert(to.clone(), u);
        }
    }

    /// What the open thread will start with, while that can still be chosen here.
    fn setup(&self) -> Option<ThreadSetup> {
        let v = self.cview()?;
        let worktree = self.new_worktree();
        (v.draft || worktree).then(|| ThreadSetup {
            provider: v.provider,
            model: v.model,
            permission_mode: v.mode,
            effort: self.effort_now(),
            worktree,
            base: self.ws.base.clone(),
        })
    }

    /// Show the choices saved with the text of the open message box.
    pub(crate) fn put_setup(&mut self, u: &Unsent, window: &mut Window, cx: &mut Context<Self>) {
        if !u.is_empty() {
            let s = u.setup.as_ref();
            if let (Some(d), Some(s)) = (&mut self.draft, s) {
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

    /// Put a text in its message box, or aside until that opens.
    pub(crate) fn put_typed(&mut self, u: Unsent, window: &mut Window, cx: &mut Context<Self>) {
        self.unsent.files.remove(&u.to);
        let Some(b) = self.box_for(&u.to).cloned() else {
            self.unsent.texts.insert(u.to.clone(), u);
            return;
        };
        self.unsent.texts.remove(&u.to);
        if !u.attachments.is_empty() {
            self.unsent.files.insert(u.to.clone(), u.attachments);
        }
        if self.unsent.to.as_ref() == Some(&u.to) {
            // An open completion popup points into the old text.
            self.complete = None;
        }
        b.update(cx, |i, cx| {
            let end = u.text.len();
            i.set_value(u.text, window, cx);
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
        let next = self.typed(&to, cx);
        if self.unsent.to.as_ref() == Some(&to) {
            return Some(next);
        }
        if self.dictating() {
            let note = Notification::info("Finish dictating to change thread");
            window.push_notification(note.id::<Dictation>(), cx);
            return None;
        }
        let left = self.unsent.to.as_ref().map(|old| self.typed(old, cx));
        self.unsent.to = Some(to);
        for u in left.into_iter().chain([next.clone()]) {
            self.put_typed(u, window, cx);
        }
        Some(next)
    }

    /// The text of the main message box goes to `to` instead, after what was left there.
    pub(crate) fn readdress(&mut self, to: MessageTo, window: &mut Window, cx: &mut Context<Self>) {
        let there = self.typed(&to, cx);
        let env = |to| self.unsent_env(to).map(|e| e.cfg.id.clone());
        let moves = self.unsent.to.as_ref().and_then(env) != env(&to);
        let old = self.unsent.to.replace(to);
        if let Some(old) = old.filter(|old| *old != there.to) {
            let mut files = self.unsent.files.remove(&old).unwrap_or_default();
            let coming = self.unsent.uploads.iter().any(|u| u.to == old);
            if moves && (coming || !files.is_empty()) {
                // They are on the server of the other environment.
                files.clear();
                self.unsent.uploads.retain(|u| u.to != old);
                let note = "The attachments stay in the other environment: attach them again";
                window.push_notification(Notification::warning(note), cx);
            }
            for u in self.unsent.uploads.iter_mut().filter(|u| u.to == old) {
                u.to = there.to.clone();
            }
            self.unsent.files.insert(there.to.clone(), files);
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
                "" => crate::attach::names(&lost.attachments),
                text => text.to_owned(),
            };
            let note = Notification::error(format!("Prompt not sent: {what}"));
            window.push_notification(note, cx);
        }
        let now = self.typed(&lost.to, cx);
        let u = Unsent {
            text: both(&lost.text, &now.text),
            setup: now.setup.or(lost.setup),
            to: lost.to,
            attachments: all(&lost.attachments, &now.attachments),
        };
        self.put(u, window, cx);
    }

    /// Every message box that was open or has a text.
    pub(crate) fn boxes(&self) -> HashSet<MessageTo> {
        let u = &self.unsent;
        let panel = self.kids.inputs.keys().cloned().map(MessageTo::Thread);
        let texts = u.texts.keys().cloned();
        panel.chain(texts).chain(u.to.clone()).collect()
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

    /// Send each text that its server does not have yet.
    pub(crate) fn save_unsent(&mut self, cx: &App) {
        let waiting = |r: &Receiver<Reply>| r.is_empty() && !r.is_closed();
        self.unsent.replies.retain(waiting);
        for to in self.boxes() {
            if !self.unsent_env(&to).is_some_and(|e| e.connected()) {
                continue;
            }
            let now = self.typed(&to, cx);
            if let Some(req) = self.unsent.saved.save(now) {
                let reply = self.unsent_env(&to).and_then(|e| e.dispatch(req));
                self.unsent.replies.extend(reply);
            }
        }
    }

    /// Save at quit; done once the servers have everything.
    pub(crate) fn save_unsent_at_quit(&mut self, cx: &App) -> impl Future<Output = ()> + use<> {
        self.save_unsent(cx);
        let mut replies = std::mem::take(&mut self.unsent.replies);
        for (env, _, _, req) in self.unsaved_pads() {
            replies.extend(self.env(&env).and_then(|e| e.dispatch(req)));
        }
        async move {
            for reply in replies {
                let _ = reply.recv().await;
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
        let now = self.typed(&theirs.to, cx);
        if let Some(u) = self.unsent.saved.arrived(&now, theirs, apart) {
            self.put(u, window, cx);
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
        self.unsent.thumbs.retry();
        let its = |to: &MessageTo| self.unsent_env(to).is_some_and(|e| e.cfg.id == env_id);
        for theirs in self.unsent.saved.listed(list, its) {
            self.unsent_changed(theirs, true, window, cx);
        }
    }
}
