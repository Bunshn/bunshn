//! What is typed but not sent, for every chat. The server keeps it, so a message begun on the
//! computer can be finished here and the other way round (`bunshn_client::unsent` has the rules).

use std::time::Instant;

use bunshn_client::unsent::{all, both};
use bunshn_protocol::{FileAt, MessageTo, Request, Thread, ThreadId, ThreadStatus, Unsent};

use crate::log::Log;
use crate::model::State;

impl State {
    /// What is typed and attached for a thread, on screen or not.
    pub fn typed(&self, to: &MessageTo) -> Unsent {
        let typed = self.unsent.get(to).filter(|u| !u.is_empty());
        typed
            .cloned()
            .unwrap_or_else(|| Unsent::nothing(to.clone()))
    }

    /// The message box of `to` has this text now.
    pub fn type_text(&mut self, to: MessageTo, text: String) {
        let setup = self.setup_to_keep(&to);
        let files = self.typed(&to).files;
        let u = Unsent {
            to: to.clone(),
            text,
            setup,
            files,
        };
        self.unsent.insert(to, u);
    }

    /// Take a file out of a message box.
    pub fn detach(&mut self, to: &MessageTo, at: &FileAt) {
        if let Some(u) = self.unsent.get_mut(to) {
            u.files.retain(|f| f.at != *at);
        }
    }

    /// Put a text that was not typed here into its message box.
    pub fn put(&mut self, u: Unsent) {
        if self.open.as_ref() == Some(&u.to) {
            self.refilled += 1;
        }
        if let MessageTo::Answer(..) = u.to {
            self.filled += 1;
        }
        self.unsent.insert(u.to.clone(), u);
    }

    /// Put a message that was not sent back into its box, before anything typed since.
    pub fn restore(&mut self, lost: Unsent) {
        let now = self.typed(&lost.to);
        self.put(Unsent {
            text: both(&lost.text, &now.text),
            setup: lost.setup.or(now.setup),
            files: all(&lost.files, &now.files),
            to: lost.to,
        });
    }

    /// The requests that save every text the server does not have yet.
    pub fn unsaved(&mut self) -> Vec<Request> {
        let texts: Vec<Unsent> = self.unsent.keys().map(|to| self.typed(to)).collect();
        let saves = texts.into_iter().filter_map(|u| self.saved.save(u));
        saves.collect()
    }

    /// Something typed that the server does not have.
    pub fn only_here(&self) -> bool {
        let mut texts = self.unsent.keys().map(|to| self.typed(to));
        texts.any(|u| self.saved.only_here(&u))
    }

    /// The server has a new text for a message box, from this phone or another device. `apart`:
    /// said at a connect.
    pub fn unsent_changed(&mut self, theirs: Unsent, apart: bool) {
        let now = self.typed(&theirs.to);
        if let Some(u) = self.saved.arrived(&now, theirs, apart) {
            // The user has not seen yet what its buttons do now.
            if let MessageTo::Answer(_, id) = &u.to
                && self.has_card(id)
            {
                self.moved = Some(Instant::now());
            }
            self.put(u);
        }
    }

    /// Every text the server has, at a connect.
    pub fn unsent_listed(&mut self, list: Vec<Unsent>) {
        for theirs in self.saved.listed(list, |_| true) {
            self.unsent_changed(theirs, true);
        }
        // Answered while the phone was away.
        let asks = |t: &ThreadId| {
            let t = self.threads.iter().find(|x| x.id == *t);
            t.is_none_or(|t| t.status == ThreadStatus::NeedsYou)
        };
        (self.unsent).retain(|to, _| !matches!(to, MessageTo::Answer(t, _) if !asks(t)));
    }

    /// The message `u` made the thread `t`. If the new thread is still on screen, its chat goes
    /// on as that thread's, with what was typed since: true, and it is to be loaded.
    pub fn started(&mut self, u: Unsent, t: Thread) -> bool {
        let id = t.id.clone();
        let to = MessageTo::Thread(id.clone());
        // Events may have said more about it already.
        if self.thread(&t.id).is_none() {
            self.threads.push(t);
        }
        if u.to == to || self.open.as_ref() != Some(&u.to) {
            return false;
        }
        let since = self.typed(&u.to);
        self.restage_to(&u.to, &to);
        self.put(Unsent::nothing(u.to));
        self.show(to.clone());
        // Until the thread's own chat is there.
        let names: Vec<_> = u.files.into_iter().map(|f| f.name).collect();
        let text = bunshn_protocol::with_attachments(&names, &u.text);
        self.logs.insert(id, Log::starting(text));
        self.put(Unsent {
            text: since.text,
            files: since.files,
            ..Unsent::nothing(to)
        });
        true
    }
}
