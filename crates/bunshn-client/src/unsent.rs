//! What is typed but not sent. The servers keep it, so it survives a restart and can be finished
//! on another device: here is what a client still has to save, and what a change made elsewhere
//! does to a message box on this device.

use std::collections::{HashMap, VecDeque};

use bunshn_protocol::{
    FileAt, HalfAnswer, MAX_UNSENT, MAX_UNSENT_FILES, MessageTo, Request, Unsent, UnsentFile,
    split_attachments, with_attachments,
};

/// What the servers have of each message box, as far as this client knows.
#[derive(Default)]
pub struct Saved {
    kept: HashMap<MessageTo, Unsent>,
    /// On its way to them, oldest first.
    on_way: HashMap<MessageTo, VecDeque<Unsent>>,
    /// How many texts of a box are on their way to a thread.
    sending: HashMap<MessageTo, usize>,
}

impl Saved {
    /// The request that saves `now`, which is in its box, unless its server has it already.
    // shortcut: a text over `MAX_UNSENT` is not kept and goes when the app quits; raise the
    // limit, or keep long texts as files, if people paste more than that.
    pub fn save(&mut self, now: Unsent) -> Option<Request> {
        let last = self.on_way.get(&now.to).and_then(|w| w.back());
        let saved = match last.or(self.kept.get(&now.to)) {
            Some(last) => *last == now,
            None => now.is_empty(),
        };
        // The server empties the box once it has the message; if it never does, the text is
        // still there to come back.
        let sending = now.is_empty() && self.sending.contains_key(&now.to);
        let big = now.text.len() > MAX_UNSENT || now.files.len() > MAX_UNSENT_FILES;
        if saved || sending || big {
            return None;
        }
        let on_way = self.on_way.entry(now.to.clone()).or_default();
        on_way.push_back(now.clone());
        Some(Request::SetUnsent(now))
    }

    /// Whether `now`, typed in its box, would be lost with this process: its server has not said
    /// that it has it.
    pub fn only_here(&self, now: &Unsent) -> bool {
        !now.is_empty() && self.kept.get(&now.to) != Some(now)
    }

    /// What to keep of a box on this device's own disk (`here.rs`), where `now` is in it, and what
    /// its server had before. `away`: that server cannot be told now, or was not when this was
    /// typed; else only what it is slow to answer for is kept.
    pub fn keep(&self, mut now: Unsent, away: bool) -> Option<(Unsent, Unsent)> {
        let had = self.kept.get(&now.to).cloned();
        let had = had.unwrap_or_else(|| Unsent::nothing(now.to.clone()));
        let on_way = self.on_way.get(&now.to).and_then(|w| w.back());
        let slow = on_way.is_some();
        if now.is_empty() && self.sending.contains_key(&now.to) {
            // The message may not have left this device either.
            now = on_way?.clone();
        }
        let big = now.text.len() > MAX_UNSENT;
        ((away || slow) && now != had && !big).then_some((now, had))
    }

    /// What a server `had` of a box when the last run of this app ended.
    pub fn restore(&mut self, had: Unsent) {
        self.kept.insert(had.to.clone(), had);
    }

    /// The text of a box is on its way to a thread. Call `sent` when the answer is there, or
    /// will not come.
    pub fn sending(&mut self, to: &MessageTo) {
        *self.sending.entry(to.clone()).or_default() += 1;
    }

    pub fn sent(&mut self, to: &MessageTo) {
        if let Some(n) = self.sending.get_mut(to) {
            *n -= 1;
            self.sending.retain(|_, n| *n > 0);
        }
    }

    /// Everything a server has, at a connect, plus the boxes it has nothing for any more. `its`:
    /// whether that server keeps a box.
    pub fn listed(&self, mut list: Vec<Unsent>, its: impl Fn(&MessageTo) -> bool) -> Vec<Unsent> {
        let known = self.kept.keys().chain(self.on_way.keys());
        let gone: Vec<Unsent> = known
            .filter(|to| its(to) && !list.iter().any(|u| u.to == **to))
            .map(|to| Unsent::nothing(to.clone()))
            .collect();
        list.extend(gone);
        list
    }

    /// A server says it has `theirs`; `now` is in that box here. Returns what to put there, `None`
    /// to leave it. `apart`: said at a connect, so the change may be from while this client was
    /// away, and what was on its way is gone.
    pub fn arrived(&mut self, now: &Unsent, theirs: Unsent, apart: bool) -> Option<Unsent> {
        let to = theirs.to.clone();
        let mut on_way = self.on_way.remove(&to).unwrap_or_default();
        // Its own, on the way back; then anything still on its way comes after `theirs`.
        // shortcut: a save that the server refuses never comes back, so that box takes no
        // changes from elsewhere until the next connect; follow the answers if that happens.
        let ours = if apart {
            on_way.contains(&theirs)
        } else {
            let own = on_way.front() == Some(&theirs);
            if own {
                on_way.pop_front();
            }
            let later = !on_way.is_empty();
            self.on_way.insert(to.clone(), on_way);
            own || later
        };
        let kept = self.kept.insert(to.clone(), theirs.clone());
        let kept = kept.unwrap_or_else(|| Unsent::nothing(to));
        if ours || theirs == kept || theirs == *now {
            None
        } else if *now == kept {
            Some(theirs)
        } else if !apart || extends(now, &theirs) {
            // Being typed in here too: the next save wins.
            None
        } else if extends(&theirs, now) {
            Some(theirs)
        } else if let MessageTo::Answer(..) = now.to {
            Some(answer(now.to.clone(), &answers(&theirs, &answers_in(now))))
        } else {
            // Changed in both places: keep both.
            let text = match (&theirs.text, &now.text) {
                (theirs, now) if now.starts_with(theirs) => now.clone(),
                (theirs, now) if theirs.starts_with(now) => theirs.clone(),
                (theirs, now) => both(theirs, now),
            };
            Some(Unsent {
                text,
                files: all(&theirs.files, &now.files),
                ..now.clone()
            })
        }
    }
}

/// What is filled in on an agent's question, as its box keeps it (`MessageTo::Answer`).
pub fn answer(to: MessageTo, half: &[HalfAnswer]) -> Unsent {
    let some = half.iter().any(|h| *h != HalfAnswer::default());
    let text = some.then(|| serde_json::to_string(half).unwrap_or_default());
    Unsent {
        text: text.unwrap_or_default(),
        ..Unsent::nothing(to)
    }
}

/// The other way round: one for each question that has any; the rest have nothing.
pub fn answers_in(u: &Unsent) -> Vec<HalfAnswer> {
    serde_json::from_str(&u.text).unwrap_or_default()
}

/// An answer begun in two places: `ours` where a question has both, and all that was typed.
fn answers(theirs: &Unsent, ours: &[HalfAnswer]) -> Vec<HalfAnswer> {
    let mut all = answers_in(theirs);
    all.resize(all.len().max(ours.len()), HalfAnswer::default());
    for (its, ours) in all.iter_mut().zip(ours) {
        if !ours.picks.is_empty() {
            its.picks.clone_from(&ours.picks);
        }
        if ours.typed.starts_with(&its.typed) {
            its.typed.clone_from(&ours.typed);
        } else if !its.typed.starts_with(&ours.typed) {
            its.typed = both(&its.typed, &ours.typed);
        }
    }
    all
}

/// `new` has all of `old`, and maybe more.
fn extends(new: &Unsent, old: &Unsent) -> bool {
    new.text.starts_with(&old.text) && old.files.iter().all(|f| new.files.contains(f))
}

/// The files of both, each once.
pub fn all(first: &[UnsentFile], since: &[UnsentFile]) -> Vec<UnsentFile> {
    let mut list = first.to_vec();
    list.extend(since.iter().filter(|f| !first.contains(f)).cloned());
    list.truncate(MAX_UNSENT_FILES);
    list
}

/// A sent message as one to edit: its words, and the files it names.
pub fn unattached(text: &str) -> (String, Vec<UnsentFile>) {
    let (paths, words) = split_attachments(text);
    let file = |path: &&str| UnsentFile {
        at: FileAt::Message((*path).to_owned()),
        name: path.rsplit(['/', '\\']).next().unwrap_or(path).to_owned(),
        size: 0,
    };
    let mut files: Vec<UnsentFile> = Vec::new();
    for f in paths.iter().map(file) {
        if !files.contains(&f) {
            files.push(f);
        }
    }
    (words.into_owned(), files)
}

/// The request that sends `u`: to its thread, after the running turn if `queue`, or as the first
/// message of a new one.
pub fn message_request(u: &Unsent, queue: bool) -> Request {
    let (mut files, mut named) = (Vec::new(), Vec::new());
    for f in &u.files {
        match &f.at {
            FileAt::Upload(id) => files.push(id.clone()),
            FileAt::Message(path) => named.push(path.clone()),
        }
    }
    let text = with_attachments(&named, &u.text);
    match (&u.to, &u.setup) {
        (MessageTo::Thread(id), None) => {
            let thread_id = id.clone();
            match (files.is_empty(), queue) {
                (true, true) => Request::QueuePrompt { thread_id, text },
                (true, false) => Request::SendPrompt { thread_id, text },
                (false, _) => Request::SendWithFiles {
                    files,
                    thread_id,
                    text,
                    queue,
                },
            }
        }
        _ => {
            let start = Unsent {
                text,
                files: Vec::new(),
                ..u.clone()
            };
            match files.is_empty() {
                true => Request::StartThread(start),
                false => Request::StartWithFiles { files, start },
            }
        }
    }
}

/// [`message_request`]; `steer`: a running turn takes it at once.
pub fn send_request(u: &Unsent, queue: bool, steer: bool) -> Request {
    match message_request(u, queue) {
        Request::QueuePrompt { thread_id, text } if steer => Request::SteerPrompt {
            thread_id,
            text,
            files: Vec::new(),
        },
        Request::SendWithFiles {
            files,
            thread_id,
            text,
            queue: true,
        } if steer => Request::SteerPrompt {
            thread_id,
            text,
            files,
        },
        req => req,
    }
}

/// `first`, then what was typed since, on a line of its own.
pub fn both(first: &str, since: &str) -> String {
    let typed = [first, since].into_iter().filter(|t| !t.trim().is_empty());
    typed.collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::{ProjectId, ThreadSetup};

    fn text(text: &str) -> Unsent {
        Unsent {
            text: text.to_owned(),
            ..Unsent::nothing(MessageTo::New(ProjectId("p".into())))
        }
    }

    #[test]
    fn a_text_is_only_here_until_its_server_has_said_so() {
        let mut s = Saved::default();
        assert!(!s.only_here(&text("")));
        s.save(text("half"));
        assert!(s.only_here(&text("half")));
        s.arrived(&text("half"), text("half"), false);
        assert!(!s.only_here(&text("half")));
    }

    #[test]
    fn typed_in_two_places_while_apart() {
        let meet = |kept: &str, now: &str, theirs: &str| {
            let mut s = Saved::default();
            s.arrived(&text(""), text(kept), true);
            let put = s.arrived(&text(now), text(theirs), true);
            put.map(|u| u.text)
        };
        // Changed only here, or not at all: it stays, and is saved next.
        assert_eq!(meet("half", "half a", "half"), None);
        // Changed only there, also when it was sent or cleared.
        assert_eq!(meet("half", "half", "half b").as_deref(), Some("half b"));
        assert_eq!(meet("half", "half", "").as_deref(), Some(""));
        // Changed in both: the longer of two that agree, else both.
        assert_eq!(meet("", "half", "half b").as_deref(), Some("half b"));
        assert_eq!(meet("half", "half a", ""), None);
        assert_eq!(meet("", "here", "there").as_deref(), Some("there\nhere"));
    }

    #[test]
    fn what_the_last_run_left_meets_what_the_server_has() {
        let mut s = Saved::default();
        s.arrived(&text(""), text("half"), true);
        let kept = |now: &str| Some((text(now), text("half")));
        assert_eq!(s.keep(text("half a"), false), None);
        assert_eq!(s.keep(text("half"), true), None);
        assert_eq!(s.keep(text("half a"), true), kept("half a"));
        assert_eq!(s.keep(text(""), true), kept(""));
        s.save(text("half a"));
        assert_eq!(s.keep(text("half a b"), false), kept("half a b"));
        // Sent, and nobody has said yet that it arrived.
        s.sending(&text("").to);
        assert_eq!(s.keep(text(""), false), kept("half a"));
        s.arrived(&text(""), text("half a"), false);
        assert_eq!(s.keep(text(""), true), None);
        let next = |now: &str, theirs: Vec<Unsent>| {
            let mut s = Saved::default();
            s.restore(text("half"));
            let list = s.listed(theirs, |_| true);
            let put = list
                .into_iter()
                .find_map(|u| s.arrived(&text(now), u, true));
            (put.map(|u| u.text), s.save(text(now)).is_some())
        };
        // Typed, or deleted, without a connection: the server gets it.
        assert_eq!(next("half a", vec![text("half")]), (None, true));
        assert_eq!(next("", vec![text("half")]), (None, true));
        assert_eq!(next("half a", vec![]), (None, true));
        // Changed on both sides.
        let both = next("here", vec![text("there")]).0;
        assert_eq!(both.as_deref(), Some("there\nhere"));
    }

    fn file(id: &str) -> UnsentFile {
        UnsentFile {
            at: FileAt::Upload(id.into()),
            name: "a.png".into(),
            size: 1,
        }
    }

    fn with(t: &str, ids: &[&str]) -> Unsent {
        Unsent {
            files: ids.iter().map(|id| file(id)).collect(),
            ..text(t)
        }
    }

    #[test]
    fn files_attached_in_two_places_while_apart() {
        // One without text is saved too, and one that is taken out is not brought back.
        let mut s = Saved::default();
        assert!(s.only_here(&with("", &["1"])));
        assert!(s.save(with("", &["1"])).is_some());
        assert!(s.save(text("")).is_some());
        let meet = |kept: Unsent, now: Unsent, theirs: Unsent| {
            let mut s = Saved::default();
            s.arrived(&text(""), kept, true);
            s.arrived(&now, theirs, true)
        };
        let one = with("a", &["1"]);
        assert_eq!(meet(one.clone(), one.clone(), text("a")), Some(text("a")));
        // Added here, or there, or in both with one text.
        assert_eq!(meet(text("a"), one.clone(), text("a")), None);
        let there = with("a b", &["2"]);
        assert_eq!(
            meet(text("a"), text("a"), there.clone()),
            Some(there.clone())
        );
        assert_eq!(meet(text(""), one, there), Some(with("a b", &["2", "1"])));
    }

    #[test]
    fn files_go_with_the_message_and_come_back_to_edit() {
        let (words, files) = unattached(&with_attachments(&["/d/1/b.txt".into()], "look"));
        assert_eq!((words.as_str(), files[0].name.as_str()), ("look", "b.txt"));
        let mut u = with("look", &["1"]);
        u.files.extend(files);
        let named = with_attachments(&["/d/1/b.txt".into()], "look");
        let Request::StartWithFiles { files, start } = message_request(&u, false) else {
            panic!("a new thread starts with them")
        };
        assert_eq!((files, start.text), (vec!["1".to_owned()], named.clone()));
        u.to = MessageTo::Thread(bunshn_protocol::ThreadId("t".into()));
        assert!(matches!(
            message_request(&u, true),
            Request::SendWithFiles { queue: true, text, .. } if text == named
        ));
        u.files.remove(0);
        assert!(matches!(
            message_request(&u, false),
            Request::SendPrompt { text, .. } if text == named
        ));
    }

    #[test]
    fn an_answer_begun_in_two_places_has_both() {
        let to = MessageTo::Answer(
            bunshn_protocol::ThreadId("t".into()),
            bunshn_protocol::ApprovalId("a".into()),
        );
        let half = |picks: &[&str], typed: &str| HalfAnswer {
            picks: picks.iter().map(|p| (*p).to_owned()).collect(),
            typed: typed.to_owned(),
        };
        let nothing = answer(to.clone(), &[half(&[], ""), half(&[], "")]);
        assert!(nothing.is_empty() && answers_in(&nothing).is_empty());
        let meet = |now: &[HalfAnswer], theirs: &[HalfAnswer]| {
            let mut s = Saved::default();
            let now = answer(to.clone(), now);
            let put = s.arrived(&now, answer(to.clone(), theirs), true);
            put.map(|u| answers_in(&u))
        };
        let ours = [half(&["A"], "here"), half(&[], "")];
        assert_eq!(meet(&ours, &[]), None);
        assert_eq!(meet(&[], &ours), Some(ours.to_vec()));
        let theirs = [half(&["B"], "there"), half(&["C", "D"], "")];
        let all = [half(&["A"], "there\nhere"), half(&["C", "D"], "")];
        assert_eq!(meet(&ours, &theirs), Some(all.to_vec()));
    }

    #[test]
    fn a_text_that_comes_back_goes_before_what_was_typed_since() {
        assert_eq!(both("fix it", ""), "fix it");
        assert_eq!(both("fix it", " "), "fix it");
        assert_eq!(both("", "and test"), "and test");
        // Also one that is part of the new text.
        assert_eq!(both("fix", "fix the tests"), "fix\nfix the tests");
    }

    #[test]
    fn a_new_threads_setup_is_kept_with_its_text() {
        let setup = ThreadSetup {
            provider: bunshn_protocol::Provider::ClaudeCode,
            model: None,
            permission_mode: Default::default(),
            effort: None,
            worktree: false,
            base: None,
        };
        let on = |worktree| Unsent {
            setup: Some(ThreadSetup {
                worktree,
                ..setup.clone()
            }),
            ..text("half")
        };
        let mut s = Saved::default();
        assert_eq!(s.arrived(&text(""), on(false), true), Some(on(false)));
        assert_eq!(s.save(on(false)), None);
        assert_eq!(s.save(on(true)), Some(Request::SetUnsent(on(true))));
        // Its own echo, then another device's choice.
        assert_eq!(s.arrived(&on(true), on(true), false), None);
        assert_eq!(s.arrived(&on(true), on(false), false), Some(on(false)));
    }

    #[test]
    fn typing_here_is_not_undone_by_a_change_from_elsewhere() {
        let mut s = Saved::default();
        s.arrived(&text(""), text("a"), true);
        // Typed a letter and took it back. Both saves are on their way, so they come after "x".
        s.save(text("ab"));
        s.save(text("a"));
        for theirs in ["x", "ab", "a"] {
            assert_eq!(s.arrived(&text("a"), text(theirs), false), None);
        }
        // Not saved yet, then unchanged.
        assert_eq!(s.arrived(&text("ab"), text("y"), false), None);
        let put = s.arrived(&text("y"), text("z"), false);
        assert_eq!(put, Some(text("z")));
    }

    #[test]
    fn a_message_without_an_answer_comes_back_unless_it_arrived() {
        let (to, message) = (text("").to, text("do it"));
        let after_a_drop = |theirs: &str| {
            let mut s = Saved::default();
            s.save(message.clone());
            s.arrived(&message, message.clone(), false);
            s.sending(&to);
            s.sending(&to);
            s.sent(&to);
            // One is still on its way: the server empties the box, not this client.
            assert_eq!(s.save(text("")), None);
            s.sent(&to);
            s.arrived(&message, text(theirs), true)
        };
        assert_eq!(after_a_drop("do it"), None);
        assert_eq!(after_a_drop(""), Some(text("")));
    }

    enum Up {
        Save(Unsent),
        Send(String),
    }

    enum Down {
        Kept(Unsent),
        Answer(Result<(), String>),
    }

    /// An app and its connection: what is on its way to the server and back.
    #[derive(Default)]
    struct Device {
        saved: Saved,
        now: String,
        /// Messages without an answer yet.
        open: Vec<String>,
        up: VecDeque<Up>,
        down: VecDeque<Down>,
    }

    impl Device {
        fn save(&mut self) {
            if let Some(Request::SetUnsent(u)) = self.saved.save(text(&self.now)) {
                self.up.push_back(Up::Save(u));
            }
        }

        fn send(&mut self) {
            if !self.now.is_empty() {
                self.save();
                let message = std::mem::take(&mut self.now);
                self.saved.sending(&text("").to);
                self.open.push(message.clone());
                self.up.push_back(Up::Send(message));
            }
        }

        /// True if a change made elsewhere got into the box.
        fn hear(&mut self, d: Down) -> bool {
            match d {
                Down::Kept(theirs) => return self.meet(theirs, false),
                Down::Answer(a) => {
                    self.open.remove(0);
                    self.saved.sent(&text("").to);
                    if let Err(back) = a {
                        self.now = both(&back, &self.now);
                    }
                }
            }
            false
        }

        fn meet(&mut self, theirs: Unsent, apart: bool) -> bool {
            let put = self.saved.arrived(&text(&self.now), theirs, apart);
            put.map(|u| self.now = u.text).is_some()
        }

        /// The connection drops and comes back: messages without an answer return to the box.
        /// True if a change made elsewhere got into the box.
        fn reconnect(&mut self, kept: &str) -> bool {
            let sent = !self.open.is_empty();
            self.up.clear();
            self.down.clear();
            for back in std::mem::take(&mut self.open).into_iter().rev() {
                self.now = both(&back, &self.now);
                self.saved.sent(&text("").to);
            }
            let list = [text(kept)].into_iter().filter(|u| !u.text.is_empty());
            let list = self.saved.listed(list.collect(), |_| true);
            let changed = list.into_iter().any(|theirs| self.meet(theirs, true));
            changed && !sent
        }
    }

    /// Two devices with slow connections that drop, in many random orders, and a server that
    /// refuses some messages: both end with the same text. With only one that is typed in, that
    /// one never changes under the user, and nothing typed is lost: it was sent, or is still in
    /// the box.
    #[test]
    fn two_devices_agree_and_nothing_typed_is_lost() {
        for seed in 1..=3000u64 {
            let mut rng = seed;
            let mut pick = |n: u64| {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1);
                (rng >> 33) % n
            };
            let mut devices = [Device::default(), Device::default()];
            let (mut server, mut sent) = (String::new(), String::new());
            // Every key types another letter, so that each can be followed.
            let (mut typed, mut deleted) = (String::new(), String::new());
            let alone = seed % 2 == 0;
            for step in 0..300 {
                // The last steps only deliver what is on its way.
                let (d, act) = (pick(2) as usize, pick(if step < 80 { 11 } else { 6 }));
                let mut undone = false;
                match act {
                    0 | 1 => devices[d].save(),
                    2 | 3 => {
                        let kept = match devices[d].up.pop_front() {
                            Some(Up::Save(u)) => Some(u.text),
                            Some(Up::Send(message)) => {
                                let answer = if pick(3) == 0 {
                                    Err(message.clone())
                                } else {
                                    sent.push_str(&message);
                                    Ok(())
                                };
                                let emptied = answer.is_ok() && server == message;
                                devices[d].down.push_back(Down::Answer(answer));
                                emptied.then(String::new)
                            }
                            None => None,
                        };
                        if let Some(kept) = kept {
                            server.clone_from(&kept);
                            for d in &mut devices {
                                d.down.push_back(Down::Kept(text(&kept)));
                            }
                        }
                    }
                    4 | 5 => {
                        if let Some(m) = devices[d].down.pop_front() {
                            undone = devices[d].hear(m);
                        }
                    }
                    6 => undone = devices[d].reconnect(&server),
                    _ if alone && d == 1 => {}
                    7 => devices[d].send(),
                    8 => deleted.extend(devices[d].now.pop()),
                    _ => {
                        let c = char::from_u32(0x4e00 + typed.chars().count() as u32).unwrap();
                        typed.push(c);
                        devices[d].now.push(c);
                    }
                }
                assert!(!(alone && d == 0 && undone), "seed {seed}");
            }
            let [a, b] = &devices;
            assert_eq!((&a.now, &b.now), (&server, &server), "seed {seed}");
            let there = |c| [&sent, &server, &deleted].iter().any(|s| s.contains(c));
            assert!(!alone || typed.chars().all(there), "seed {seed}");
        }
    }
}
