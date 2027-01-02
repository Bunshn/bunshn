//! Which chats read their replies aloud, and what is read: one reply after the other, a sentence at
//! a time. The app has the sentences spoken and plays them; what comes next is decided here.

use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};

use bunshn_protocol::{MessageTo, ThreadId, ThreadStatus};

use crate::{Core, Inner, lock, model};

const FILE: &str = "aloud.json";
/// Replies that wait for their turn.
const MOST: usize = 20;

/// What is read aloud now.
#[derive(uniffi::Record, Debug, Clone, PartialEq)]
pub struct Aloud {
    /// Tells this sentence from all others.
    pub id: u64,
    pub say: String,
    /// The sentence after it, to have it ready; "" at the end.
    pub next: String,
    /// The replies that wait for their turn.
    pub more: u32,
}

#[derive(Default)]
pub struct Reader {
    file: PathBuf,
    /// The chats that were switched on or off, by computer and chat. The others are as the settings say.
    set: BTreeMap<String, bool>,
    /// The chat that is listened to, and whether its agent works.
    at: Option<(MessageTo, bool)>,
    /// The sentences of each reply that is still to be read; of the first one, what is left.
    replies: VecDeque<VecDeque<String>>,
    /// Counts the sentences.
    id: u64,
    /// What the settings say, as the app said it last.
    usual: bool,
}

impl Reader {
    pub fn open(dir: &Path) -> Self {
        let file = dir.join(FILE);
        let set = fs::read(&file).ok();
        let set = set.and_then(|json| serde_json::from_slice(&json).ok());
        Self {
            file,
            set: set.unwrap_or_default(),
            ..Self::default()
        }
    }

    fn write(&self) {
        // It is a switch: at worst it is as it was before.
        if let Ok(json) = serde_json::to_vec(&self.set) {
            let _ = fs::write(&self.file, json);
        }
    }

    fn add(&mut self, sentences: Vec<String>) {
        if !sentences.is_empty() && self.replies.len() <= MOST {
            self.replies.push_back(sentences.into());
        }
    }

    fn now(&self) -> Option<Aloud> {
        let reply = self.replies.front()?;
        let after = self.replies.get(1).and_then(|r| r.front());
        Some(Aloud {
            id: self.id,
            say: reply.front()?.clone(),
            next: reply.get(1).or(after).cloned().unwrap_or_default(),
            more: self.replies.len() as u32 - 1,
        })
    }

    /// The sentence `id` was heard.
    fn heard(&mut self, id: u64) {
        if id != self.id {
            return;
        }
        self.id += 1;
        if let Some(reply) = self.replies.front_mut() {
            reply.pop_front();
            if reply.is_empty() {
                self.replies.pop_front();
            }
        }
    }

    /// Go on with the next reply.
    fn skip(&mut self) {
        self.id += 1;
        self.replies.pop_front();
    }

    fn stop(&mut self) {
        self.id += 1;
        self.replies.clear();
    }
}

fn key(computer: &str, to: &MessageTo) -> String {
    format!(
        "{computer} {}",
        serde_json::to_string(to).unwrap_or_default()
    )
}

impl Inner {
    /// Whether the open chat reads its replies aloud; `usual` is what the settings say.
    fn aloud(&self, usual: bool) -> bool {
        let to = self.state.open.as_ref();
        let set = to.and_then(|to| self.reader.set.get(&key(&self.computer, to)));
        set.copied().unwrap_or(usual)
    }

    /// A new thread is made: it goes on as it was set before.
    pub fn aloud_made(&mut self, from: &MessageTo, id: &ThreadId) {
        let to = MessageTo::Thread(id.clone());
        if *from == to {
            return;
        }
        if let Some(on) = self.reader.set.remove(&key(&self.computer, from)) {
            self.reader.set.insert(key(&self.computer, &to), on);
            self.reader.write();
        }
        if let Some((at, _)) = self.reader.at.as_mut().filter(|(at, _)| at == from) {
            *at = to;
        }
    }

    /// A turn has begun or ended. The next one may begin before the app looks.
    pub fn aloud_turned(&mut self) {
        if self.reader.at.is_some() {
            self.listen(self.reader.usual);
        }
    }

    /// Look whether the open chat has a new reply to read. Another chat ends what is read.
    fn listen(&mut self, usual: bool) {
        let open = self
            .state
            .open
            .clone()
            .filter(|_| !self.state.helpers.shown());
        let Some(to) = open else {
            self.reader.at = None;
            return self.reader.stop();
        };
        let thread = self.state.open_thread();
        let works = thread.is_some_and(|t| t.status != ThreadStatus::Idle);
        let before = self.reader.at.replace((to.clone(), works));
        match before {
            Some((at, worked)) if at == to => {
                if worked && !works && self.aloud(usual) {
                    let log = self.state.log();
                    let said = log.map_or(Vec::new(), |log| model::speakable(&log.rows));
                    self.reader.add(said);
                }
            }
            _ => self.reader.stop(),
        }
    }
}

#[uniffi::export]
impl Core {
    /// Whether the open chat reads its replies aloud. `usual`: what the settings say, for a chat
    /// that was not switched.
    pub fn reads_aloud(&self, usual: bool) -> bool {
        lock(&self.inner).aloud(usual)
    }

    /// Switch it for the open chat.
    pub fn read_aloud(&self, on: bool) {
        let mut me = lock(&self.inner);
        if let Some(to) = me.state.open.clone() {
            let key = key(&me.computer, &to);
            me.reader.set.insert(key, on);
            me.reader.write();
            if !on {
                me.reader.stop();
            }
        }
        drop(me);
        self.listener.changed();
    }

    /// What is to be read now, `None` for nothing. Ask whenever something has changed: this is how
    /// a reply that has just ended is heard of.
    pub fn aloud(&self, usual: bool) -> Option<Aloud> {
        let mut me = lock(&self.inner);
        me.reader.usual = usual;
        me.listen(usual);
        me.reader.now()
    }

    /// The sentence `Aloud::id` was read.
    pub fn aloud_heard(&self, id: u64) {
        lock(&self.inner).reader.heard(id);
        self.listener.changed();
    }

    /// Leave the rest of this reply out.
    pub fn aloud_skip(&self) {
        lock(&self.inner).reader.skip();
        self.listener.changed();
    }

    /// Read nothing more of what there is.
    pub fn aloud_stop(&self) {
        lock(&self.inner).reader.stop();
        self.listener.changed();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::Phone;
    use bunshn_protocol::ThreadStatus::{Idle, Working};

    fn replies(phone: &Phone, text: &str) {
        phone.turns_to("a", Working);
        now(phone);
        phone.user_says("a", "Go on");
        phone.agent_says("a", text);
        phone.turns_to("a", Idle);
    }

    /// Two sentences that are too long to be spoken as one.
    const LONG: &str = "It was the queue that lost the frame, as the reader was started before the \
        new sink was there, and nothing told the other side to send the first frame again. The order \
        is changed now, so that the sink is there first, and the queue keeps up to sixty-four frames \
        for as long as there is no connection, which is enough for a short break.";

    fn now(phone: &Phone) -> Option<(String, u32)> {
        phone.core.aloud(false).map(|a| (a.say, a.more))
    }

    #[test]
    fn a_new_reply_waits_for_the_one_that_is_read() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.core.read_aloud(true);
        assert_eq!(now(&phone), None, "what was said before is not read");
        replies(&phone, LONG);
        let first = phone.core.aloud(false).unwrap();
        assert!(first.say.starts_with("It was the queue"), "{first:?}");
        assert!(first.next.starts_with("and nothing told"), "{first:?}");
        // The next turn does not end it.
        replies(&phone, "All the tests pass on this computer.");
        assert_eq!(now(&phone), Some((first.say.clone(), 1)));
        phone.core.aloud_heard(first.id);
        phone.core.aloud_heard(first.id);
        assert_eq!(
            now(&phone),
            Some((first.next, 1)),
            "heard twice, it counts once"
        );
        phone.core.aloud_skip();
        assert_eq!(
            now(&phone),
            Some(("All the tests pass on this computer.".into(), 0))
        );
        phone.core.open("b".into());
        assert_eq!(now(&phone), None, "another chat ends it");
    }

    #[test]
    fn a_reply_counts_also_when_the_next_turn_begins_at_once() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        phone.core.read_aloud(true);
        phone.turns_to("a", Working);
        now(&phone);
        phone.user_says("a", "Go on");
        phone.agent_says("a", "All the tests pass on this computer.");
        // Nobody looks in between: a message was waiting.
        phone.turns_to("a", Idle);
        phone.turns_to("a", Working);
        assert_eq!(
            now(&phone),
            Some(("All the tests pass on this computer.".into(), 0))
        );
    }

    #[test]
    fn each_chat_has_its_own_switch() {
        let phone = Phone::new(vec![]);
        phone.core.open("a".into());
        assert!(phone.core.reads_aloud(true), "as the settings say");
        phone.core.read_aloud(false);
        assert!(!phone.core.reads_aloud(true));
        phone.core.open("b".into());
        assert!(phone.core.reads_aloud(true));
        let kept = Reader::open(&phone.core.dir);
        assert_eq!(kept.set.into_values().collect::<Vec<_>>(), [false]);
    }

    #[test]
    fn a_new_thread_goes_on_as_it_was_set() {
        let phone = Phone::new(vec![]);
        phone.core.new_thread(None);
        phone.core.read_aloud(true);
        let from = lock(&phone.core.inner).state.open.clone().unwrap();
        lock(&phone.core.inner).aloud_made(&from, &ThreadId("a".into()));
        phone.core.open("a".into());
        assert!(phone.core.reads_aloud(false));
    }
}
