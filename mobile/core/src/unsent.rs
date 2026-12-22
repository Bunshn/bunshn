//! What is typed but not sent, for every chat. The server keeps it, so a message begun on the
//! computer can be finished here and the other way round (`bunshn_client::unsent` has the rules).

use bunshn_client::unsent::both;
use bunshn_protocol::{MessageTo, Provider, Request, Thread, ThreadSetup, Unsent};

use crate::log::Log;
use crate::model::State;

impl State {
    /// What is typed for a thread, on screen or not.
    pub fn typed(&self, to: &MessageTo) -> Unsent {
        let typed = self.unsent.get(to).filter(|u| !u.text.is_empty());
        typed
            .cloned()
            .unwrap_or_else(|| Unsent::nothing(to.clone()))
    }

    /// The message box of `to` has this text now.
    pub fn type_text(&mut self, to: MessageTo, text: String) {
        let setup = self.setup(&to);
        self.unsent.insert(to.clone(), Unsent { to, text, setup });
    }

    /// What a thread will start with: as chosen on the computer, else like the newest thread of
    /// its project, or like its parent. `None` for a thread that needs nothing more.
    pub fn setup(&self, to: &MessageTo) -> Option<ThreadSetup> {
        if let Some(chosen) = self.unsent.get(to).and_then(|u| u.setup.clone()) {
            return Some(chosen);
        }
        let like = match to {
            MessageTo::Thread(_) => return None,
            MessageTo::Child(_) => self.thread(to.thread()?)?,
            MessageTo::New(id) => {
                let its = self.threads.iter().filter(|t| t.project_id == *id);
                its.max_by_key(|t| (!t.archived, t.updated_at))?
            }
        };
        Some(ThreadSetup {
            provider: like.provider,
            model: like.model.clone(),
            permission_mode: like.permission_mode,
            effort: like.effort,
            worktree: false,
            base: None,
        })
    }

    /// The harness of a thread, also of one that is still to be made.
    pub fn provider(&self, to: &MessageTo) -> Option<Provider> {
        let made = to.thread().and_then(|id| self.thread(id));
        let new = self.setup(to).map(|s| s.provider);
        new.or(made.map(|t| t.provider))
    }

    /// Put a text that was not typed here into its message box.
    pub fn put(&mut self, u: Unsent) {
        if self.open.as_ref() == Some(&u.to) {
            self.refilled += 1;
        }
        self.unsent.insert(u.to.clone(), u);
    }

    /// Put a message that was not sent back into its box, before anything typed since.
    pub fn restore(&mut self, lost: Unsent) {
        let now = self.typed(&lost.to);
        self.put(Unsent {
            text: both(&lost.text, &now.text),
            setup: lost.setup.or(now.setup),
            to: lost.to,
        });
    }

    /// The requests that save every text the server does not have yet.
    pub fn unsaved(&mut self) -> Vec<Request> {
        let texts: Vec<Unsent> = self.unsent.keys().map(|to| self.typed(to)).collect();
        let saves = texts.into_iter().filter_map(|u| self.saved.save(u));
        saves.collect()
    }

    /// The server has a new text for a message box, from this phone or another device. `apart`:
    /// said at a connect.
    pub fn unsent_changed(&mut self, theirs: Unsent, apart: bool) {
        let now = self.typed(&theirs.to);
        if let Some(u) = self.saved.arrived(&now, theirs, apart) {
            self.put(u);
        }
    }

    /// Every text the server has, at a connect.
    pub fn unsent_listed(&mut self, list: Vec<Unsent>) {
        for theirs in self.saved.listed(list, |_| true) {
            self.unsent_changed(theirs, true);
        }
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
        let since = self.typed(&u.to).text;
        self.put(Unsent::nothing(u.to));
        self.show(to.clone());
        // Until the thread's own chat is there.
        self.logs.insert(id, Log::starting(u.text));
        self.put(Unsent {
            text: since,
            ..Unsent::nothing(to)
        });
        true
    }
}
