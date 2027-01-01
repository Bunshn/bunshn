//! Messages on their way from this device. Each is kept here, and on the disk
//! (`here::Store::write_waiting`), until its server has answered: without a connection it waits and
//! goes by itself, and after a lost answer it goes again with the same number, by which the server
//! tells that it has it (`Request::SendMessage`). The rules are the same in both apps.

use std::collections::{HashMap, HashSet};

use bunshn_protocol::{
    FileAt, MAX_UNSENT_FILES, MessageTo, Outgoing, ProjectId, Reads, Unsent, UnsentFile,
};
use serde_json::{Value, json};

use crate::unsent::both;

const HOUR: i64 = 60 * 60 * 1000;
/// A server keeps an upload that nothing names for a day: after this long it is uploaded again.
const UPLOAD_LASTS: i64 = 12 * HOUR;

/// A file that no server has: this device has its bytes, under `id`.
#[derive(Debug, Clone, PartialEq)]
pub struct HereFile {
    pub id: String,
    pub name: String,
    pub size: u64,
    /// The upload it is at the server, and since when (Unix ms).
    pub up: Option<(String, i64)>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Waiting {
    /// Whose server is to have it.
    pub env: String,
    /// Its number (`Outgoing::id`).
    pub id: String,
    /// Its `files` are those that a server has already.
    pub message: Unsent,
    pub files: Vec<HereFile>,
    pub steer: bool,
    /// As `Outgoing::open`.
    pub open: bool,
    pub extra: Option<bool>,
    /// What of it was pasted: for `Request::NotTyped`, each time before it goes.
    pub pasted: Vec<String>,
    /// The project of its thread, for when that is gone.
    pub project: Option<ProjectId>,
    /// Unix ms, as all times here.
    pub written: i64,
    /// When it was first sent. From then on the server may have it, so it cannot be taken back.
    pub tried: Option<i64>,
}

impl Waiting {
    /// `None` only if there are no random numbers.
    pub fn new(env: String, message: Unsent, now: i64) -> Option<Self> {
        Some(Self {
            env,
            id: crate::random_hex(16).ok()?,
            message,
            files: Vec::new(),
            steer: false,
            open: true,
            extra: None,
            pasted: Vec::new(),
            project: None,
            written: now,
            tried: None,
        })
    }

    /// Its text and files as a message box has them. `there`: the thread it was for still is;
    /// else it goes to the box of a new one in the same project. What no server has is not in it.
    pub fn to_box(&self, there: bool) -> Unsent {
        let to = match (&self.project, there) {
            (Some(p), false) => MessageTo::New(p.clone()),
            _ => self.message.to.clone(),
        };
        Unsent {
            to,
            ..self.message.clone()
        }
    }

    /// The names of all its files.
    pub fn names(&self) -> Vec<String> {
        let there = self.message.files.iter().map(|f| f.name.clone());
        there
            .chain(self.files.iter().map(|f| f.name.clone()))
            .collect()
    }

    /// It and a later one of the same box, as one: what goes back into the box goes at once, and in
    /// order.
    fn and(mut self, later: Self) -> Self {
        self.message.text = both(&self.message.text, &later.message.text);
        self.message.files.extend(later.message.files);
        self.files.extend(later.files);
        self.pasted.extend(later.pasted);
        self
    }

    /// What is sent: all its files are at the server.
    fn whole(&self) -> Unsent {
        let mut u = self.message.clone();
        u.files.extend(self.files.iter().filter_map(|f| {
            let (upload, _) = f.up.clone()?;
            Some(UnsentFile {
                at: FileAt::Upload(upload),
                name: f.name.clone(),
                size: f.size,
            })
        }));
        u.files.truncate(MAX_UNSENT_FILES);
        u
    }

    pub(crate) fn to_json(&self) -> Value {
        let files: Vec<Value> = (self.files.iter())
            .map(|f| json!({"id": f.id, "name": f.name, "size": f.size, "up": f.up}))
            .collect();
        json!({
            "env": self.env, "id": self.id, "message": self.message, "files": files,
            "steer": self.steer, "open": self.open, "extra": self.extra, "pasted": self.pasted,
            "project": self.project, "written": self.written, "tried": self.tried,
        })
    }

    pub(crate) fn from_json(v: &Value) -> Option<Self> {
        macro_rules! get {
            ($v:expr, $key:literal) => {
                serde_json::from_value($v.get($key)?.clone()).ok()?
            };
        }
        let files = v.get("files")?.as_array()?.iter().map(|f| {
            Some(HereFile {
                id: get!(f, "id"),
                name: get!(f, "name"),
                size: get!(f, "size"),
                up: get!(f, "up"),
            })
        });
        Some(Self {
            env: get!(v, "env"),
            id: get!(v, "id"),
            message: get!(v, "message"),
            files: files.collect::<Option<_>>()?,
            steer: get!(v, "steer"),
            open: get!(v, "open"),
            extra: get!(v, "extra"),
            pasted: get!(v, "pasted"),
            project: get!(v, "project"),
            written: get!(v, "written"),
            tried: get!(v, "tried"),
        })
    }
}

/// What a server said of `Request::SendMessage` since the last connect.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Takes {
    /// Connected, and it has not said anything yet.
    Asked,
    /// An older one.
    No,
    /// It knows a number for so many days.
    For(u32),
}

/// What is to be done now (`Outbox::next`).
#[derive(Debug, Clone, PartialEq)]
pub enum Next {
    /// Give the server this file of the message `id`, in the name of `to`; then `uploaded` or
    /// `refused`.
    Upload {
        id: String,
        to: MessageTo,
        file: HereFile,
    },
    /// Write the list down, tell the server what was `pasted`, and send it; then `answered` or
    /// `refused`.
    Send { out: Outgoing, pasted: Vec<String> },
    /// To an older server: it is not kept here any more. As before, it goes back to its box if the
    /// answer does not come. `Unsent` has all its files. Then `sent_before`, which lets the next
    /// one go.
    AsBefore { w: Waiting, message: Unsent },
    /// Nobody can tell any more whether it arrived. It goes back to its box, and the user is told.
    Unknown(Waiting),
}

/// The messages of all servers, oldest first.
#[derive(Default)]
pub struct Outbox {
    list: Vec<Waiting>,
    /// Those for which an answer is to come.
    busy: HashSet<String>,
    /// The boxes with one on its way to an older server.
    before: HashSet<(String, MessageTo)>,
    servers: HashMap<String, Takes>,
    online: HashSet<String>,
}

impl Outbox {
    pub fn new(list: Vec<Waiting>) -> Self {
        Self {
            list,
            ..Self::default()
        }
    }

    /// For the disk.
    pub fn list(&self) -> &[Waiting] {
        &self.list
    }

    pub fn of<'a>(&'a self, to: &'a MessageTo) -> impl Iterator<Item = &'a Waiting> {
        self.list.iter().filter(move |w| w.message.to == *to)
    }

    pub fn add(&mut self, w: Waiting) {
        self.list.push(w);
    }

    /// Whether messages to this server go through here: not if it is known to be an older one, or
    /// has not said yet.
    pub fn takes(&self, env: &str) -> bool {
        match self.servers.get(env) {
            // Not connected since the app started: `next` finds out.
            None => true,
            Some(Takes::For(_)) => true,
            Some(Takes::Asked | Takes::No) => false,
        }
    }

    /// Whether the user can still take it back: it has never left.
    pub fn is_free(&self, w: &Waiting) -> bool {
        w.tried.is_none()
    }

    pub fn connected(&mut self, env: &str) {
        self.online.insert(env.to_owned());
        self.servers.insert(env.to_owned(), Takes::Asked);
        self.stop(env);
    }

    /// `EphemeralEvent::TakesMessages`.
    pub fn takes_for(&mut self, env: &str, days: u32) {
        self.servers.insert(env.to_owned(), Takes::For(days));
    }

    /// The server answered any request. It says what it takes before that, so one that has not is
    /// an older one. True if that is news.
    pub fn heard(&mut self, env: &str) -> bool {
        let asked = self.servers.get(env) == Some(&Takes::Asked);
        if asked {
            self.servers.insert(env.to_owned(), Takes::No);
        }
        asked
    }

    /// The connection is gone, and with it every answer that was to come.
    pub fn disconnected(&mut self, env: &str) {
        self.online.remove(env);
        if self.servers.get(env) == Some(&Takes::Asked) {
            self.servers.remove(env);
        }
        self.stop(env);
    }

    fn stop(&mut self, env: &str) {
        let its = self.list.iter().filter(|w| w.env == env);
        for w in its {
            self.busy.remove(&w.id);
        }
        self.before.retain(|(of, _)| of != env);
    }

    /// The user removed the server, or its list of threads says what is gone: those that `gone`
    /// names are taken out. Those of one box come as one.
    pub fn take_out(&mut self, gone: impl Fn(&Waiting) -> bool) -> Vec<Waiting> {
        let mut out: Vec<Waiting> = Vec::new();
        for w in self.list.extract_if(.., |w| gone(w)) {
            self.busy.remove(&w.id);
            let its = |o: &Waiting| o.env == w.env && o.message.to == w.message.to;
            match out.iter().position(its) {
                Some(at) => {
                    let first = out.remove(at);
                    out.insert(at, first.and(w));
                }
                None => out.push(w),
            }
        }
        out
    }

    /// The server refused the message `id`, or a file of it. The later ones to the same thread come
    /// with it, as one: they were written to follow it.
    pub fn refused(&mut self, id: &str) -> Option<Waiting> {
        let at = self.list.iter().position(|w| w.id == id)?;
        let (env, to) = (self.list[at].env.clone(), self.list[at].message.to.clone());
        if !matches!(to, MessageTo::Thread(_)) {
            return self.answered(id);
        }
        // None before it: they go in order.
        self.take_out(|w| w.env == env && w.message.to == to).pop()
    }

    /// An older server has answered, or cannot any more, the message of `to` that went as before.
    pub fn sent_before(&mut self, env: &str, to: &MessageTo) {
        self.before.remove(&(env.to_owned(), to.clone()));
    }

    /// What can go to `env` now. Of each message box one at a time, in the order they were written:
    /// call it again after each answer, and at a connect once the server has said what it takes.
    pub fn next(&mut self, env: &str, now: i64, reads: Reads) -> Vec<Next> {
        let takes = match self.servers.get(env) {
            Some(takes) if self.online.contains(env) && *takes != Takes::Asked => *takes,
            _ => return Vec::new(),
        };
        let mut out = Vec::new();
        let mut gone = Vec::new();
        let mut boxes: Vec<MessageTo> = Vec::new();
        for w in self.list.iter_mut().filter(|w| w.env == env) {
            if boxes.contains(&w.message.to) {
                continue;
            }
            let lost = w.tried.is_some_and(|at| match takes {
                // A day less: this device's clock need not be right.
                Takes::For(days) => now - at >= (i64::from(days) - 1) * 24 * HOUR,
                _ => true,
            });
            if lost {
                gone.push(w.id.clone());
                out.push(Next::Unknown(w.clone()));
                continue;
            }
            boxes.push(w.message.to.clone());
            let of = (env.to_owned(), w.message.to.clone());
            if self.before.contains(&of) {
                continue;
            }
            if self.busy.contains(&w.id) {
                continue;
            }
            let old = |f: &&HereFile| f.up.as_ref().is_none_or(|(_, at)| now - at > UPLOAD_LASTS);
            if let Some(file) = w.files.iter().find(old) {
                self.busy.insert(w.id.clone());
                out.push(Next::Upload {
                    id: w.id.clone(),
                    to: w.message.to.clone(),
                    file: file.clone(),
                });
                continue;
            }
            if takes == Takes::No {
                self.before.insert(of);
                gone.push(w.id.clone());
                out.push(Next::AsBefore {
                    message: w.whole(),
                    w: w.clone(),
                });
                continue;
            }
            self.busy.insert(w.id.clone());
            w.tried.get_or_insert(now);
            out.push(Next::Send {
                out: Outgoing {
                    id: w.id.clone(),
                    message: w.whole(),
                    steer: w.steer,
                    open: w.open,
                    waited_ms: u64::try_from(now - w.written).unwrap_or(0),
                    extra: w.extra,
                    reads,
                },
                pasted: w.pasted.clone(),
            });
        }
        self.list.retain(|w| !gone.contains(&w.id));
        out
    }

    /// The server has the file `file` of the message `id`, as `upload`.
    pub fn uploaded(&mut self, id: &str, file: &str, upload: String, now: i64) {
        self.busy.remove(id);
        let w = self.list.iter_mut().find(|w| w.id == id);
        if let Some(f) = w.and_then(|w| w.files.iter_mut().find(|f| f.id == file)) {
            f.up = Some((upload, now));
        }
    }

    /// The server has the message: it is not kept here any more.
    pub fn answered(&mut self, id: &str) -> Option<Waiting> {
        self.busy.remove(id);
        let at = self.list.iter().position(|w| w.id == id)?;
        Some(self.list.remove(at))
    }

    /// The user takes it back: `None` if it may have arrived.
    pub fn take_back(&mut self, id: &str) -> Option<Waiting> {
        let free = self.list.iter().any(|w| w.id == id && self.is_free(w));
        free.then(|| self.answered(id)).flatten()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bunshn_protocol::ThreadId;

    fn to(thread: &str) -> MessageTo {
        MessageTo::Thread(ThreadId(thread.into()))
    }

    fn waiting(thread: &str, text: &str, now: i64) -> Waiting {
        let message = Unsent {
            text: text.into(),
            ..Unsent::nothing(to(thread))
        };
        Waiting::new("e".into(), message, now).unwrap()
    }

    /// The texts that go, each with its number.
    fn sent(next: &[Next]) -> Vec<(String, String)> {
        let one = |n: &Next| match n {
            Next::Send { out, .. } => Some((out.message.text.clone(), out.id.clone())),
            _ => None,
        };
        next.iter().filter_map(one).collect()
    }

    fn texts(next: &[Next]) -> Vec<String> {
        sent(next).into_iter().map(|(text, _)| text).collect()
    }

    const DAY: i64 = 24 * HOUR;

    #[test]
    fn they_go_in_order_once_the_server_is_back() {
        let mut o = Outbox::default();
        for (thread, text) in [("a", "1"), ("a", "2"), ("b", "3")] {
            o.add(waiting(thread, text, 0));
        }
        let reads = Reads::default();
        assert_eq!(o.next("e", 1, reads), []);
        o.connected("e");
        assert_eq!(o.next("e", 1, reads), [], "it has not said what it takes");
        o.takes_for("e", 30);
        assert!(!o.heard("e"));
        let first = o.next("e", 5, reads);
        assert_eq!(texts(&first), ["1", "3"]);
        let Next::Send { out, .. } = &first[0] else {
            unreachable!()
        };
        assert_eq!(out.waited_ms, 5);
        assert_eq!(o.next("e", 5, reads), []);

        // The answer is lost: the same number again, and nothing overtakes it.
        o.disconnected("e");
        assert_eq!(o.next("e", 6, reads), []);
        assert!(o.take_back(&sent(&first)[0].1).is_none(), "it may be there");
        o.connected("e");
        o.takes_for("e", 30);
        assert_eq!(sent(&o.next("e", 7, reads)), sent(&first));
        let second = o.of(&to("a")).nth(1).unwrap().id.clone();
        assert!(o.answered(&sent(&first)[0].1).is_some());
        assert_eq!(texts(&o.next("e", 8, reads)), ["2"]);
        assert!(o.take_back(&second).is_none());
        // One that never left can be taken back.
        o.add(waiting("a", "4", 8));
        let last = o.list().last().unwrap().id.clone();
        assert_eq!(o.take_back(&last).unwrap().message.text, "4");
    }

    #[test]
    fn a_number_is_not_used_longer_than_the_server_knows_it() {
        let reads = Reads::default();
        for (later, known) in [(28 * DAY, true), (29 * DAY, false)] {
            let mut o = Outbox::default();
            o.add(waiting("a", "1", 0));
            o.connected("e");
            o.takes_for("e", 30);
            o.next("e", 0, reads);
            // Also over a restart of the app. What only waited goes, however long that was.
            let list = o.list().to_vec();
            let list = list
                .iter()
                .map(|w| Waiting::from_json(&w.to_json()).unwrap());
            let mut o = Outbox::new(list.collect());
            o.add(waiting("a", "2", 0));
            o.connected("e");
            o.takes_for("e", 30);
            let next = o.next("e", later, reads);
            match known {
                true => assert_eq!(texts(&next), ["1"]),
                false => {
                    assert!(matches!(&next[0], Next::Unknown(w) if w.message.text == "1"));
                    assert_eq!(texts(&next), ["2"]);
                }
            }
        }
    }

    #[test]
    fn an_older_server_gets_them_as_before() {
        let mut o = Outbox::default();
        assert!(o.takes("e"), "nobody knows yet");
        o.add(waiting("a", "1", 0));
        o.add(waiting("a", "2", 0));
        o.connected("e");
        assert!(!o.takes("e"));
        assert!(o.heard("e") && !o.heard("e"));
        let next = o.next("e", 1, Reads::default());
        assert!(matches!(&next[..], [Next::AsBefore { message, .. }] if message.text == "1"));
        // The next one waits until that is answered.
        assert_eq!(o.list().len(), 1);
        assert_eq!(o.next("e", 1, Reads::default()), []);
        o.sent_before("e", &to("a"));
        let next = o.next("e", 1, Reads::default());
        assert!(matches!(&next[..], [Next::AsBefore { message, .. }] if message.text == "2"));
        o.disconnected("e");
        assert!(!o.takes("e"), "as it was");
    }

    #[test]
    fn its_files_go_first_and_again_when_they_are_old() {
        let reads = Reads::default();
        let mut o = Outbox::default();
        let mut w = waiting("a", "look", 0);
        w.files = vec![HereFile {
            id: "f".into(),
            name: "a.png".into(),
            size: 3,
            up: None,
        }];
        let id = w.id.clone();
        o.add(w);
        let upload = |o: &mut Outbox, now| {
            o.connected("e");
            o.takes_for("e", 30);
            matches!(&o.next("e", now, reads)[..], [Next::Upload { .. }])
        };
        assert!(upload(&mut o, 0));
        o.disconnected("e");
        assert!(upload(&mut o, 1));
        o.uploaded(&id, "f", "up1".into(), 1);
        let next = o.next("e", 1, reads);
        let [Next::Send { out, .. }] = &next[..] else {
            panic!("{next:?}")
        };
        assert_eq!(out.message.files[0].at, FileAt::Upload("up1".into()));
        o.disconnected("e");
        assert!(upload(&mut o, DAY));
    }

    #[test]
    fn what_goes_back_keeps_its_order() {
        let mut o = Outbox::default();
        for (thread, text) in [("a", "1"), ("b", "x"), ("a", "2"), ("a", "3")] {
            o.add(waiting(thread, text, 0));
        }
        let first = o.list()[0].id.clone();
        assert_eq!(o.refused(&first).unwrap().message.text, "1\n2\n3");
        o.add(waiting("b", "y", 0));
        let out = o.take_out(|_| true);
        let out: Vec<_> = out.iter().map(|w| &*w.message.text).collect();
        assert_eq!(out, ["x\ny"]);
    }

    #[test]
    fn a_message_of_a_thread_that_is_gone_goes_to_a_new_one() {
        let mut w = waiting("a", "1", 0);
        w.project = Some(ProjectId("p".into()));
        assert_eq!(w.to_box(true).to, to("a"));
        assert_eq!(w.to_box(false).to, MessageTo::New(ProjectId("p".into())));
    }
}
