//! Chats are read without the computer (`kept`).

use std::fs;

use bunshn_protocol::{Approval, ScratchPage, ToolCall, TurnInfo};

use super::*;

const DAY: i64 = 24 * 60 * 60 * 1000;

impl Phone {
    fn at(&self, heard: u64, head: u64) {
        let me = lock(&self.core.inner);
        let at = &me.net.as_ref().unwrap().at;
        at.heard.store(heard, Ordering::Relaxed);
        at.head.store(head, Ordering::Relaxed);
    }

    /// An event of the computer's log.
    fn event(&self, seq: u64, e: Event) {
        let head = {
            let me = lock(&self.core.inner);
            me.net.as_ref().unwrap().at.head.load(Ordering::Relaxed)
        };
        self.at(seq, head.max(seq));
        self.hear(NetMsg::Event(e));
    }

    /// Answer the requests for pages with one that says `text`, and those for turns. What they
    /// were for.
    fn answered(&self, text: &str) -> Vec<String> {
        let mut pages = Vec::new();
        while let Ok((id, req)) = self.requests.try_recv() {
            let reply = match req {
                Request::GetTimelinePage {
                    thread_id, limit, ..
                } if limit > 1 => {
                    pages.push(thread_id.0.clone());
                    page(vec![msg(1, Role::Assistant, text)])
                }
                Request::GetTimelinePage { .. } => page(vec![]),
                Request::GetTurns { .. } => Response::Turns(vec![]),
                _ => Response::Ok,
            };
            self.hear(NetMsg::Response(id, Ok(reply)));
        }
        pages
    }

    /// All that was to be written or read has been, and what was read is here.
    fn settled(&self) {
        settled(&self.core);
    }

    /// The wait before chats are fetched is over.
    fn fetch(&self) {
        let mut me = lock(&self.core.inner);
        me.kept.fetch_now();
        me.fetch_next();
    }

    /// Android ends the app, after it was left.
    pub fn stop(self) -> PathBuf {
        self.core.save();
        self.settled();
        lock(&self.core.inner).store = None;
        let dir = folder();
        fs::remove_dir(&dir).unwrap();
        fs::rename(&self.core.dir, &dir).unwrap();
        dir
    }

    fn says(&self) -> Vec<String> {
        let text = |i: Item| match i {
            Item::Assistant { text, .. } => Some(text),
            _ => None,
        };
        self.items().into_iter().filter_map(text).collect()
    }

    fn titles(&self) -> Vec<(String, Status)> {
        let all = self.core.threads(false, true, true).into_iter();
        let its = |i| match i {
            ListItem::Thread { title, status, .. } => Some((title, status)),
            _ => None,
        };
        all.filter_map(its).collect()
    }

    fn files(&self) -> Vec<String> {
        self.settled();
        let home = self.core.dir.join("chats").join("aa".repeat(32));
        let all = fs::read_dir(home).into_iter().flatten().flatten();
        let mut all: Vec<_> = all.map(|f| f.file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }
}

pub fn settled(core: &Core) {
    let (tx, rx) = std::sync::mpsc::channel();
    let job = move || _ = tx.send(());
    lock(&core.inner).kept.disk_job(job);
    rx.recv().unwrap();
}

fn page_of(timeline: Timeline) -> Response {
    Response::TimelinePage {
        timeline,
        more: false,
        users_before: 0,
    }
}

fn page(messages: Vec<bunshn_protocol::Message>) -> Response {
    page_of(Timeline {
        messages,
        ..Default::default()
    })
}

fn ended(id: &str) -> Event {
    Event::TurnCompleted {
        thread_id: tid(id),
        turn_id: TurnId("t".into()),
        usage: None,
        ok: true,
        error: None,
    }
}

fn snapshot(ids: &[&str]) -> Snapshot {
    Snapshot {
        projects: vec![project("p", "Shop")],
        threads: ids.iter().map(|id| thread(id, "p", 1)).collect(),
        ..Default::default()
    }
}

/// The app starts, as `connect` does it.
pub fn start(dir: PathBuf) -> Phone {
    let phone = Phone::start(dir);
    // On Wi-Fi: on mobile data finished chats are not fetched.
    *phone.told.6.lock().unwrap() = true;
    phone.keeps();
    lock(&phone.core.inner).take_here();
    phone
}

/// The texts on the disk that no computer has, and whose they are.
fn only_here(phone: &Phone) -> Vec<(String, String)> {
    let list = phone.core.dir.join(bunshn_protocol::UNSENT_HERE);
    let list = fs::read(list.join("list.json")).unwrap_or(b"[[],[]]".into());
    type Lists = (Vec<(String, Unsent, Unsent)>, Vec<()>);
    let (texts, _): Lists = serde_json::from_slice(&list).unwrap();
    let text = |(env, now, _): (String, Unsent, _)| (env[..2].to_owned(), now.text);
    texts.into_iter().map(text).collect()
}

/// Something is typed for another computer, which is not there.
fn typed_for_bb(phone: &Phone) {
    let mut me = lock(&phone.core.inner);
    me.computers.put(pairing("bb", "t"));
    me.here.0.texts.push(bunshn_client::here::Text {
        env: "bb".repeat(32),
        now: text(to("a"), "for the other"),
        had: Unsent::nothing(to("a")),
    });
}

/// Up to event 10, with the chats of these threads opened and read.
fn read(ids: &[&str]) -> Phone {
    let phone = start(folder());
    phone.at(10, 10);
    phone.hear(NetMsg::Online(Some(snapshot(&["a", "b", "c"])), vec![]));
    for id in ids {
        phone.core.open((*id).into());
        assert_eq!(phone.answered(&format!("old {id}")), [*id]);
        phone.core.leave();
    }
    phone.answered("");
    phone
}

/// Change what was written of the list of threads.
fn edit_list(dir: &Path, change: impl Fn(&mut serde_json::Value)) {
    let file = dir.join("chats").join("aa".repeat(32)).join("list.json");
    let mut list = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    change(&mut list);
    fs::write(file, serde_json::to_vec(&list).unwrap()).unwrap();
}

#[test]
fn threads_and_opened_chats_are_there_without_the_computer() {
    let phone = start(read(&["a"]).stop());
    assert_eq!(phone.titles().len(), 3);
    assert!(phone.core.saved_at().is_some());
    phone.hear(gone());
    phone.core.open("a".into());
    phone.settled();
    assert_eq!(phone.says(), ["old a"]);
    assert!(!phone.chat().missing);
    // This one was never opened.
    phone.core.open("b".into());
    phone.settled();
    assert!(phone.says().is_empty() && phone.chat().missing);
    assert_eq!(phone.core.saved_at(), None);
    // Nothing is asked of a computer that is away: it would answer out of place.
    assert!(phone.requests.try_recv().is_err());
}

/// The computer does not say again what did not change since.
#[test]
fn goals_and_limits_are_known_after_a_start() {
    let phone = read(&["a"]);
    phone.event(
        11,
        Event::LimitStopChanged {
            thread_id: tid("a"),
            stop: Some(bunshn_protocol::LimitStop {
                thread_id: tid("a"),
                name: "5-hour".into(),
                resets_at: None,
                resume_at: None,
                held: false,
                tries: 0,
            }),
        },
    );
    let phone = start(phone.stop());
    phone.core.open("a".into());
    assert_eq!(phone.core.working_line(), None, "it may be over by now");
    phone.at(11, 11);
    phone.hear(NetMsg::Online(None, vec![]));
    let line = phone.core.working_line().unwrap();
    assert_eq!(line.lead, "5-hour limit");
}

#[test]
fn only_what_is_new_is_loaded() {
    let phone = start(read(&["a", "b"]).stop());
    assert_eq!(lock(&phone.core.inner).kept.heard, 10);
    phone.at(10, 12);
    phone.hear(NetMsg::Online(None, vec![]));
    phone.core.open("a".into());
    phone.settled();
    // Until all that was missed is here, nobody knows if the chat is all there.
    assert!(phone.answered("").is_empty());
    phone.hear(NetMsg::Offline(Link::Connecting));
    phone.hear(NetMsg::Online(None, vec![]));
    phone.event(11, ended("b"));
    phone.event(12, Event::ThreadUpdated(thread("c", "p", 9)));
    assert!(phone.answered("").is_empty(), "nothing is new in a");
    assert_eq!(phone.says(), ["old a"]);
    phone.core.open("b".into());
    phone.settled();
    assert_eq!(phone.says(), ["old b"]);
    assert_eq!(phone.answered("new b"), ["b"]);
    assert_eq!(phone.says(), ["new b"]);
    // It is not news that a turn ended while the app was not there.
    assert!(phone.told.0.lock().unwrap().is_empty());
}

#[test]
fn a_chat_on_screen_is_not_loaded_again_for_nothing() {
    let phone = read(&[]);
    phone.core.open("a".into());
    assert_eq!(phone.answered("old a"), ["a"]);
    phone.hear(gone());
    phone.hear(NetMsg::Online(None, vec![]));
    assert!(phone.answered("").is_empty());
    phone.hear(gone());
    phone.at(10, 11);
    phone.hear(NetMsg::Online(None, vec![]));
    phone.event(11, ended("a"));
    assert_eq!(phone.answered("new a"), ["a"]);
    // With a whole list nobody knows what was missed.
    phone.hear(gone());
    phone.at(9000, 9000);
    phone.hear(NetMsg::Online(Some(snapshot(&["a", "b"])), vec![]));
    assert_eq!(phone.answered("newer a"), ["a"]);
}

#[test]
fn a_thread_that_ends_its_turn_is_kept_without_being_opened() {
    let phone = read(&[]);
    let mut kid = thread("kid", "p", 1);
    kid.parent_id = Some(tid("a"));
    phone.event(11, Event::ThreadCreated(kid));
    phone.event(12, ended("kid"));
    phone.event(13, ended("b"));
    phone.fetch();
    assert_eq!(phone.answered("done b"), ["b"]);
    let phone = start(phone.stop());
    phone.core.open("b".into());
    phone.settled();
    assert_eq!(phone.says(), ["done b"]);
}

#[test]
fn on_mobile_data_only_the_open_chat_is_fetched_after_its_turn() {
    let phone = read(&["b"]);
    *phone.told.6.lock().unwrap() = false;
    phone.core.open("a".into());
    phone.settled();
    phone.answered("old a");
    phone.event(11, ended("b"));
    phone.event(12, ended("a"));
    phone.fetch();
    assert_eq!(phone.answered("new"), ["a"]);
    // The copy of the other one is not taken for up to date: it is asked for again.
    let phone = start(phone.stop());
    phone.at(12, 12);
    phone.hear(NetMsg::Online(None, vec![]));
    phone.core.open("b".into());
    phone.settled();
    assert_eq!(phone.says(), ["old b"]);
    assert_eq!(phone.answered("new b"), ["b"]);
}

#[test]
fn what_a_thread_is_at_is_only_said_with_the_computer() {
    let phone = read(&["a"]);
    let mut works = thread("a", "p", 2);
    works.status = ThreadStatus::Working;
    let mut asks = thread("b", "p", 2);
    asks.status = ThreadStatus::NeedsYou;
    phone.event(11, Event::ThreadUpdated(works));
    phone.event(12, Event::ThreadUpdated(asks));
    phone.answered("");
    let phone = start(start(phone.stop()).stop());
    let idle = |(_, s): &(String, Status)| *s == Status::Idle;
    assert!(phone.titles().iter().all(idle));
    phone.told.2.lock().unwrap().clear();
    phone.hear(NetMsg::Online(None, vec![]));
    let status = |phone: &Phone, id: &str| {
        let all = phone.titles();
        all.into_iter().find(|(title, _)| title == id).unwrap().1
    };
    assert_eq!(status(&phone, "a"), Status::Working);
    assert_eq!(status(&phone, "b"), Status::NeedsYou);
    // What waits is said by `review`, as at every start.
    assert!(!phone.told.2.lock().unwrap().is_empty());
    assert!(phone.told.0.lock().unwrap().is_empty());
}

#[test]
fn only_text_is_kept_and_an_old_ask_has_no_answer() {
    let phone = read(&[]);
    let call = |name: &str, input: &str| ToolCall {
        thread_id: tid("a"),
        call_id: name.into(),
        name: name.into(),
        input_summary: String::new(),
        input_json: input.into(),
        ok: Some(true),
        output_excerpt: Some("the output".into()),
        after_message_id: 1,
        started_at: 1,
        finished_at: Some(2),
    };
    let ask = Approval {
        approval_id: ApprovalId("ap".into()),
        thread_id: tid("a"),
        call_id: None,
        tool_name: "Bash".into(),
        input_summary: String::new(),
        input_json: r#"{"command":"cargo publish"}"#.into(),
        questions: vec![],
    };
    let t = Timeline {
        messages: vec![msg(1, Role::User, "go")],
        tool_calls: vec![
            call("Bash", r#"{"command":"cargo test"}"#),
            call("Write", r#"{"file_path":"/a.rs","content":"the change"}"#),
            // As OpenCode names it.
            call(
                "edit",
                r#"{"filePath":"/b.rs","oldString":"the change","newString":"the change"}"#,
            ),
        ],
        approvals: vec![ask],
        ..Default::default()
    };
    phone.core.open("a".into());
    let (id, _) = loop {
        let next = phone.requests.try_recv().unwrap();
        if matches!(next.1, Request::GetTimelinePage { .. }) {
            break next;
        }
    };
    phone.hear(NetMsg::Response(id, Ok(page_of(t.clone()))));
    phone.answered("");
    assert!(!phone.core.step("Bash".into()).unwrap().away);
    let phone = start(phone.stop());
    let file = format!("chats/{}/t-a.json", "aa".repeat(32));
    let kept = fs::read_to_string(phone.core.dir.join(file)).unwrap();
    assert!(kept.contains("cargo test") && kept.contains("/a.rs") && kept.contains("/b.rs"));
    assert!(!kept.contains("the output") && !kept.contains("the change"));
    phone.core.open("a".into());
    phone.settled();
    let asks = |phone: &Phone| {
        let ask = |i| match i {
            Item::Asks { ask } => Some(ask.closed),
            _ => None,
        };
        phone.items().into_iter().find_map(ask)
    };
    assert_eq!(asks(&phone), Some(true));
    let step = phone.core.step("Bash".into()).unwrap();
    assert!(step.away && step.output.is_empty());
    // Not even in the moment after the computer is back: a yes to what is not all said.
    phone.hear(NetMsg::Online(None, vec![]));
    phone.core.answer("ap".into(), Answer::Once);
    let sent = std::iter::from_fn(|| phone.requests.try_recv().ok());
    let answers = |r: &(u64, Request)| matches!(r.1, Request::AnswerApproval { .. });
    assert!(!sent.into_iter().any(|r| answers(&r)));
    // To look at a step gets the rest.
    phone.core.step("Bash".into());
    let (id, _) = phone.requests.try_recv().unwrap();
    phone.hear(NetMsg::Response(id, Ok(page_of(t))));
    assert_eq!(asks(&phone), Some(false));
    assert!(!phone.core.step("Bash".into()).unwrap().away);
}

#[test]
fn chats_are_kept_for_14_days_also_while_the_computer_is_away() {
    let dir = read(&["a", "b"]).stop();
    let now = now_ms();
    edit_list(&dir, |list| {
        list["at"] = (now - 13 * DAY).into();
        list["chats"]["b"]["stale"] = true.into();
        list["chats"]["b"]["at"] = (now - 15 * DAY).into();
    });
    let phone = start(dir);
    assert_eq!(phone.files(), ["list.json", "t-a.json"]);
    // Two days later, without a start in between.
    lock(&phone.core.inner).kept.age(2 * DAY);
    phone.core.wake();
    assert!(phone.files().is_empty());
    assert!(phone.titles().is_empty() && phone.core.saved_at().is_none());

    let dir = read(&["a"]).stop();
    edit_list(&dir, |list| list["at"] = (now - 15 * DAY).into());
    let phone = start(dir);
    assert!(phone.files().is_empty() && phone.titles().is_empty());
}

#[test]
fn the_chats_of_other_computers_age_too_and_those_of_unknown_ones_go() {
    let dir = read(&["a"]).stop();
    let chats = dir.join("chats");
    let copy = |cert: &str, at: i64| {
        let to = chats.join(cert.repeat(32));
        fs::create_dir_all(&to).unwrap();
        let list = fs::read(chats.join("aa".repeat(32)).join("list.json")).unwrap();
        let mut list: serde_json::Value = serde_json::from_slice(&list).unwrap();
        list["at"] = at.into();
        fs::write(to.join("list.json"), list.to_string()).unwrap();
        to
    };
    let mut all = Computers::default();
    for cert in ["aa", "bb", "cc"] {
        all.put(pairing(cert, "t"));
    }
    all.save(&dir).unwrap();
    let now = now_ms();
    let new = copy("bb", now);
    let old = copy("cc", now - 15 * DAY);
    let unknown = copy("dd", now);
    let told: Arc<Told> = Default::default();
    let core = Core::new(dir.to_str().unwrap().into(), told);
    settled(&core);
    assert!(new.exists() && !old.exists() && !unknown.exists());
    core.forget("bb".repeat(32));
    settled(&core);
    assert!(!new.exists());
    drop(core);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn beyond_20_mb_the_chats_unread_for_longest_go() {
    let phone = read(&[]);
    let big = "x".repeat(3_500_000);
    for id in ["a", "b", "c", "d", "e", "f"] {
        phone.event(11, Event::ThreadCreated(thread(id, "p", 1)));
        phone.core.open(id.into());
        assert_eq!(phone.answered(&big), [id]);
        phone.core.leave();
        std::thread::sleep(Duration::from_millis(2));
        if id == "d" {
            // Read again: "b" is the oldest now.
            phone.core.open("a".into());
            phone.settled();
            phone.core.leave();
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    phone.core.save();
    assert_eq!(
        phone.files(),
        ["list.json", "t-a.json", "t-d.json", "t-e.json", "t-f.json"]
    );
    // One that is too long for all is not kept.
    phone.core.open("c".into());
    phone.answered(&"x".repeat(5_000_000));
    assert_eq!(phone.files().len(), 5);
}

#[test]
fn switched_off_the_chats_go_and_what_was_not_sent_stays() {
    let phone = read(&["a"]);
    let id = "aa".repeat(32);
    phone.core.open("a".into());
    phone.hear(gone());
    phone.core.typed("not sent".into());
    phone.core.save();
    assert!(phone.core.keeps_chats() && phone.core.has_unsent(id.clone()));
    phone.core.keep_chats(false);
    assert!(phone.files().is_empty() && !phone.core.keeps_chats());
    phone.hear(NetMsg::Online(None, vec![]));
    phone.hear(gone());
    let phone = start(phone.stop());
    assert!(phone.files().is_empty() && phone.titles().is_empty());
    assert!(phone.core.has_unsent(id));
    phone.core.open("a".into());
    // Its thread is known again with the computer.
    phone.hear(NetMsg::Online(Some(snapshot(&["a"])), vec![]));
    phone.core.open("a".into());
    assert_eq!(phone.core.text(), "not sent");
    phone.answered("a");
    assert!(phone.files().is_empty());
    phone.core.keep_chats(true);
    assert_eq!(phone.files(), ["list.json"]);
}

#[test]
fn cleared_chats_do_not_come_back_until_the_computer_does() {
    let phone = read(&["a"]);
    phone.hear(gone());
    phone.core.clear_chats();
    phone.core.save();
    assert!(phone.files().is_empty());
    phone.hear(NetMsg::Online(None, vec![]));
    phone.core.save();
    assert_eq!(phone.files(), ["list.json"]);
}

#[test]
fn a_computer_that_is_forgotten_leaves_nothing() {
    let phone = read(&["a"]);
    phone.core.save();
    assert_eq!(phone.files().len(), 2);
    phone.core.open("a".into());
    phone.hear(gone());
    phone.core.typed("not sent".into());
    typed_for_bb(&phone);
    phone.core.save();
    let others = ("bb".to_owned(), "for the other".to_owned());
    let both = [others.clone(), ("aa".into(), "not sent".into())];
    assert_eq!(only_here(&phone), both);
    phone.core.forget("aa".repeat(32));
    phone.core.save();
    assert!(phone.files().is_empty());
    assert_eq!(only_here(&phone), [others]);
    assert!(!phone.core.has_unsent("aa".repeat(32)));
}

#[test]
fn a_phone_that_the_computer_no_longer_knows_deletes_its_chats_only() {
    let phone = start(read(&["a"]).stop());
    phone.core.open("a".into());
    phone.core.typed("not sent".into());
    phone.attach(vec![phone.picked("shot.png", 3, false)]);
    let shot = lock(&phone.core.inner).state.store.clone();
    typed_for_bb(&phone);
    lock(&phone.core.inner).state.off = [ProjectId("p".into())].into();
    phone.core.save();
    // Once may be a token that was swapped at this moment.
    phone.hear(NetMsg::Offline(Link::Unknown));
    assert_eq!((phone.files().len(), only_here(&phone).len()), (2, 2));
    phone.hear(NetMsg::Offline(Link::Unknown));
    assert!(phone.files().is_empty() && phone.titles().is_empty());
    assert_eq!(phone.core.link(), Link::Unknown);
    // The token may only have run out: what is nowhere else stays, also over a start.
    let all = [
        ("bb".to_owned(), "for the other".to_owned()),
        ("aa".to_owned(), "not sent".to_owned()),
    ];
    phone.core.save();
    assert!(phone.files().is_empty());
    assert_eq!(only_here(&phone), all);
    assert!(phone.core.has_unsent("aa".repeat(32)) && attach::holds(&shot));
    let me = lock(&phone.core.inner);
    assert!(me.state.off.contains(&ProjectId("p".into())));
    // Paired again, it needs the whole list.
    let at = &me.net.as_ref().unwrap().at;
    assert_eq!(at.heard.load(Ordering::Relaxed), 0);
    drop(me);
    let phone = start(phone.stop());
    phone.hear(NetMsg::Online(Some(snapshot(&["a"])), vec![]));
    phone.core.open("a".into());
    let files = |c: Chat| c.files.into_iter().map(|f| f.name).collect::<Vec<_>>();
    assert_eq!(phone.core.text(), "not sent");
    assert_eq!(files(phone.chat()), ["shot.png"]);
    // Only the user throws it away.
    phone.core.forget("aa".repeat(32));
    assert!(!phone.core.has_unsent("aa".repeat(32)));
}

#[test]
fn what_was_said_waits_until_the_phone_is_known_again() {
    let phone = start(read(&["a"]).stop());
    phone.core.open("a".into());
    phone.hear(gone());
    let core = &phone.core;
    let words = core.dictate(vec![0; 4], Polish::Verbatim, String::new(), false);
    let server = async {
        smol::Timer::after(Duration::from_millis(20)).await;
        phone.hear(NetMsg::Offline(Link::Unknown));
        phone.hear(NetMsg::Offline(Link::Unknown));
        assert!(core.has_unsent("aa".repeat(32)));
        phone.hear(NetMsg::Online(Some(snapshot(&["a"])), vec![]));
        loop {
            let (id, req) = phone.requests.recv().await.unwrap();
            if matches!(req, Request::Transcribe { .. }) {
                break phone.hear(NetMsg::Response(id, Ok(Response::Text("hello".into()))));
            }
        }
    };
    smol::block_on(smol::future::zip(words, server)).0.unwrap();
    core.open("a".into());
    assert_eq!(core.text(), "hello");
}

#[test]
fn a_request_that_comes_in_a_kept_chat_can_be_answered() {
    let phone = read(&["a"]);
    let phone = start(phone.stop());
    phone.core.open("a".into());
    phone.settled();
    phone.hear(NetMsg::Online(None, vec![]));
    assert!(phone.answered("").is_empty(), "the chat is up to date");
    let asked = |id: &str| Event::ApprovalRequested {
        thread_id: tid("a"),
        approval_id: ApprovalId(id.into()),
        tool_name: "Bash".into(),
        input_summary: String::new(),
        input_json: r#"{"command":"cargo publish"}"#.into(),
        call_id: None,
    };
    phone.event(11, asked("new"));
    let closed = || {
        let ask = |i| match i {
            Item::Asks { ask } => Some((ask.id, ask.closed)),
            _ => None,
        };
        phone
            .items()
            .into_iter()
            .filter_map(ask)
            .collect::<Vec<_>>()
    };
    assert_eq!(closed(), [("new".to_owned(), false)]);
    phone.asked();
    phone.core.answer("new".into(), Answer::Once);
    let answers = |r: &Request| matches!(r, Request::AnswerApproval { approval_id, .. } if approval_id.0 == "new");
    assert!(phone.asked().0.iter().any(answers));
}

#[test]
fn a_chat_that_the_list_does_not_name_is_deleted() {
    let dir = read(&["a"]).stop();
    let chats = dir.join("chats");
    let (mine, other) = (chats.join("aa".repeat(32)), chats.join("bb".repeat(32)));
    fs::create_dir_all(&other).unwrap();
    for file in ["list.json", "t-a.json"] {
        fs::copy(mine.join(file), other.join(file)).unwrap();
    }
    // Android ended the app before the list was written.
    fs::write(mine.join("t-lost.json"), "{}").unwrap();
    fs::write(other.join("t-lost.json"), "{}").unwrap();
    let mut all = Computers::default();
    all.put(pairing("aa", "t"));
    all.put(pairing("bb", "t"));
    all.current = Some("aa".repeat(32));
    all.save(&dir).unwrap();
    let core = Core::new(dir.to_str().unwrap().into(), Arc::<Told>::default());
    settled(&core);
    for home in [mine, other] {
        assert!(!home.join("t-lost.json").exists());
        assert!(home.join("t-a.json").exists() && home.join("list.json").exists());
    }
    drop(core);
    let _ = fs::remove_dir_all(dir);
}

#[test]
fn a_deleted_thread_leaves_nothing() {
    let phone = read(&["a", "b", "c"]);
    phone.event(
        11,
        Event::ThreadDeleted {
            thread_id: tid("a"),
        },
    );
    phone.core.save();
    assert_eq!(phone.files(), ["list.json", "t-b.json", "t-c.json"]);
    // While the phone was away.
    phone.hear(NetMsg::Online(Some(snapshot(&["c"])), vec![]));
    assert_eq!(phone.files(), ["list.json", "t-c.json"]);
}

#[test]
fn what_does_not_fit_is_thrown_away() {
    let old = |list: &mut serde_json::Value| list["format"][1] = 1.into();
    let broken = |list: &mut serde_json::Value| list["threads"] = "?".into();
    for change in [&old as &dyn Fn(&mut serde_json::Value), &broken] {
        let dir = read(&["a"]).stop();
        edit_list(&dir, change);
        let phone = start(dir);
        assert!(phone.files().is_empty() && phone.titles().is_empty());
        assert_eq!(lock(&phone.core.inner).kept.heard, 0);
    }
    // One broken chat is loaded again, and the rest stays.
    let dir = read(&["a", "b"]).stop();
    let home = dir.join("chats").join("aa".repeat(32));
    fs::write(home.join("t-a.json"), "{half").unwrap();
    let phone = start(dir);
    phone.hear(NetMsg::Online(None, vec![]));
    phone.core.open("a".into());
    phone.settled();
    assert_eq!(phone.answered("again"), ["a"]);
    assert_eq!(phone.says(), ["again"]);
}

#[test]
fn an_id_that_is_no_file_name_is_not_kept() {
    let phone = read(&[]);
    for id in ["../../computers", "a/b", "a:b", "", "ü"] {
        phone.event(11, Event::ThreadCreated(thread(id, "p", 1)));
        phone.core.open(id.into());
        phone.answered("x");
        phone.event(12, Event::ThreadDeleted { thread_id: tid(id) });
    }
    phone.core.save();
    assert_eq!(phone.files(), ["list.json"]);
    // The chats, and the lock of the drafts.
    assert_eq!(fs::read_dir(&phone.core.dir).unwrap().count(), 2);
}

#[test]
fn drafts_are_there_with_their_files_and_do_not_double() {
    let mut draft = text(to("a"), "look at");
    draft.files = vec![bunshn_protocol::UnsentFile {
        at: bunshn_protocol::FileAt::Upload("u".into()),
        name: "shot.png".into(),
        size: 3,
    }];
    let phone = read(&[]);
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(
        draft.clone(),
    )));
    let phone = start(phone.stop());
    phone.hear(gone());
    phone.core.open("a".into());
    assert_eq!(phone.core.text(), "look at");
    assert_eq!(phone.chat().files[0].name, "shot.png");
    // The computer has it: nothing would be lost.
    assert!(!phone.core.has_unsent("aa".repeat(32)));
    // It was changed there meanwhile.
    draft.text = "see".into();
    phone.hear(NetMsg::Online(None, vec![draft]));
    assert_eq!(phone.core.text(), "see");
}

#[test]
fn turns_are_kept_with_their_page() {
    let phone = read(&[]);
    phone.core.open("a".into());
    let turn = TurnInfo {
        files_changed: 5,
        finished_at: Some(5),
        has_checkpoint: true,
        ..log::tests::turn(Some(true), false)
    };
    while let Ok((id, req)) = phone.requests.try_recv() {
        let reply = match req {
            Request::GetTimelinePage { .. } => page(vec![msg(1, Role::User, "go")]),
            Request::GetTurns { .. } => Response::Turns(vec![turn.clone()]),
            _ => Response::Ok,
        };
        phone.hear(NetMsg::Response(id, Ok(reply)));
    }
    let phone = start(phone.stop());
    phone.core.open("a".into());
    phone.settled();
    let changed = |i: &Item| matches!(i, Item::Changed { files: 5, .. });
    assert!(phone.items().iter().any(changed));
}

#[test]
fn another_computer_leaves_its_drafts_until_the_user_forgets_it() {
    let phone = read(&[]);
    typed_for_bb(&phone);
    phone.core.open("a".into());
    phone.hear(gone());
    phone.core.typed("not sent".into());
    phone.core.save();
    let bb = "bb".repeat(32);
    assert!(phone.core.has_unsent(bb.clone()));
    let mut me = lock(&phone.core.inner);
    // It does not know this phone any more.
    crate::kept::delete_chats(&mut me, &phone.core.dir, &bb);
    drop(me);
    assert!(phone.core.has_unsent(bb.clone()));
    let mut me = lock(&phone.core.inner);
    crate::kept::delete(&mut me, &phone.core.dir, &bb);
    drop(me);
    assert_eq!(only_here(&phone), [("aa".into(), "not sent".into())]);
    assert!(!phone.core.has_unsent(bb));
}

#[test]
fn a_draft_typed_since_the_list_was_kept_is_there_once() {
    let phone = read(&["a"]);
    phone.core.open("a".into());
    // The kept list has the beginning, as the computer does.
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::UnsentChanged(text(
        to("a"),
        "half",
    ))));
    let phone = start(phone.stop());
    phone.hear(gone());
    phone.core.open("a".into());
    assert_eq!(phone.core.text(), "half");
    phone.core.typed("half a day".into());
    let phone = start(phone.stop());
    phone.core.open("a".into());
    assert_eq!(phone.core.text(), "half a day");
    phone.hear(NetMsg::Online(None, vec![text(to("a"), "half")]));
    assert_eq!(phone.core.text(), "half a day");
}

#[test]
fn what_was_written_on_a_page_outlives_the_app() {
    let sheet = |id, version, text: &str| ScratchPage {
        id,
        text: text.into(),
        version,
        by: None,
        mark: 0,
        web: false,
    };
    for keep in [true, false] {
        let phone = read(&["a"]);
        let (core, id) = (&phone.core, "aa".repeat(32));
        core.keep_chats(keep);
        core.open("a".into());
        phone.asked();
        core.read_scratchpad("a".into());
        phone.pages(phone.asks_pages(), vec![sheet(1, 1, "a"), sheet(2, 1, "b")]);
        core.scratch_typed("a".into(), 2, "b, mine".into());
        assert!(core.has_unsent(id.clone()));
        // The save is on its way when the connection drops, and then Android ends the app.
        core.save();
        let (_, _, mark) = phone.saves().unwrap();
        phone.hear(gone());

        let phone = start(phone.stop());
        let core = &phone.core;
        assert!(core.has_unsent(id.clone()));
        core.open("a".into());
        core.read_scratchpad("a".into());
        phone.settled();
        let pages = core.scratchpad("a".into()).pages;
        let ids: Vec<i64> = pages.iter().map(|p| p.id).collect();
        assert_eq!(ids, if keep { vec![1, 2] } else { vec![2] });
        assert_eq!(phone.words(2), "b, mine");

        // The computer had the save, and an agent has written since: nothing is there twice.
        let phone = start(phone.stop());
        let core = &phone.core;
        phone.hear(NetMsg::Online(Some(snapshot(&["a"])), vec![]));
        let theirs = ScratchPage {
            mark,
            ..sheet(2, 3, "b, mine\nand more")
        };
        phone.pages(phone.asks_pages(), vec![sheet(1, 1, "a"), theirs]);
        assert_eq!(phone.words(2), "b, mine\nand more");
        assert_eq!(phone.saves(), None);
        assert!(!core.has_unsent(id.clone()));
        assert_eq!(core.scratchpad("a".into()).pages.len(), 2);

        // Not for a thread that is gone.
        core.scratch_typed("a".into(), 2, "new".into());
        core.save();
        phone.hear(gone());
        let phone = start(phone.stop());
        phone.hear(NetMsg::Online(Some(snapshot(&["b"])), vec![]));
        assert!(!phone.core.has_unsent(id.clone()));
    }
}

#[test]
fn what_was_written_on_a_page_goes_with_its_computer() {
    let phone = read(&["a"]);
    let id = "aa".repeat(32);
    phone.core.open("a".into());
    phone.asked();
    phone.core.read_scratchpad("a".into());
    let sheet = ScratchPage {
        id: 1,
        text: "a".into(),
        version: 1,
        by: None,
        mark: 0,
        web: false,
    };
    phone.pages(phone.asks_pages(), vec![sheet]);
    phone.core.scratch_typed("a".into(), 1, "mine".into());
    phone.hear(gone());
    let store = attach::store(&phone.core.dir, &id);
    assert!(attach::holds(&store));
    phone.core.forget(id);
    phone.core.save();
    assert!(!store.exists());
}

#[test]
fn automations_stay_without_the_computer_and_when_it_is_back() {
    let daily = |id: &str| bunshn_protocol::Automation {
        id: id.into(),
        project_id: ProjectId("p".into()),
        name: id.into(),
        prompt: "Go".into(),
        trigger: bunshn_protocol::Trigger::Every { minutes: 60 },
        target: bunshn_protocol::AutomationTarget::NewThread,
        enabled: true,
        created_by: None,
        last_run: None,
        next_run: None,
        last_error: None,
    };
    let phone = read(&[]);
    phone.event(11, Event::AutomationSaved(daily("x")));
    let phone = start(phone.stop());
    let names = || {
        let rows = phone.core.automations().into_iter();
        rows.map(|r| r.name).collect::<Vec<_>>()
    };
    assert_eq!(names(), ["x"]);
    phone.at(11, 12);
    phone.hear(NetMsg::Online(None, vec![]));
    phone.event(12, Event::AutomationSaved(daily("y")));
    assert_eq!(names(), ["x", "y"]);
}

/// "a" is over the settled "k", with a page of `limit` messages for each.
fn family(phone: &Phone) {
    let mut list = snapshot(&["a", "k", "w"]);
    for t in &mut list.threads[1..] {
        t.parent_id = Some(tid("a"));
        t.origin = Some(bunshn_protocol::ThreadOrigin::Agent);
    }
    list.threads[1].settled_at = Some(1);
    phone.at(10, 10);
    phone.hear(NetMsg::Online(Some(list), vec![]));
}

/// The chat pages asked for since, each answered with one message that says how long it is.
fn pages(phone: &Phone, role: Role) -> Vec<(String, u32)> {
    pages_at(phone, role, 1)
}

/// The same, where the newest message of each chat is the `n`-th.
fn pages_at(phone: &Phone, role: Role, n: i64) -> Vec<(String, u32)> {
    let mut asked = Vec::new();
    while let Ok((id, req)) = phone.requests.try_recv() {
        let reply = match req {
            Request::GetTimelinePage {
                thread_id, limit, ..
            } => {
                let text = match n {
                    1 => format!("{} {limit}", thread_id.0),
                    _ => format!("{} {limit} no. {n}", thread_id.0),
                };
                asked.push((thread_id.0, limit));
                page(vec![msg(n, role, &text)])
            }
            Request::GetTurns { .. } => Response::Turns(vec![TurnInfo {
                started_at: 5,
                finished_at: Some(9),
                ..log::tests::turn(Some(true), false)
            }]),
            _ => Response::Ok,
        };
        phone.hear(NetMsg::Response(id, Ok(reply)));
    }
    asked
}

fn card(phone: &Phone, id: &str) -> crate::work::Worker {
    let me = lock(&phone.core.inner);
    me.state.kid_worker(&tid(id)).unwrap()
}

#[test]
fn a_settled_sub_thread_loads_its_reply_and_its_page_when_it_is_opened() {
    let phone = start(folder());
    family(&phone);
    phone.core.open("a".into());
    let asked = pages(&phone, Role::Assistant);
    let (whole, reply) = (|id: &str| (id.to_owned(), PAGE), ("k".to_owned(), 1));
    assert_eq!(asked, [whole("a"), reply, whole("w")]);
    let k = card(&phone, "k");
    assert_eq!((&*k.line, k.state), ("k 1", crate::work::WorkerState::Done));
    phone.core.open("k".into());
    assert_eq!(pages(&phone, Role::Assistant), [whole("k")]);
    assert_eq!(phone.says(), [format!("k {PAGE}")]);
    phone.core.leave();
    phone.core.open("k".into());
    assert!(pages(&phone, Role::Assistant).is_empty(), "it is here");
}

#[test]
fn a_settled_sub_thread_that_works_again_loads_its_page_once() {
    let phone = start(folder());
    family(&phone);
    phone.core.open("a".into());
    pages(&phone, Role::Assistant);
    phone.event(
        11,
        Event::ThreadUpdated(Thread {
            parent_id: Some(tid("a")),
            status: ThreadStatus::Working,
            ..thread("k", "p", 9)
        }),
    );
    phone.event(12, Event::ThreadUpdated(thread("c", "p", 9)));
    assert_eq!(pages(&phone, Role::Assistant), [("k".to_owned(), PAGE)]);
}

#[test]
fn a_nested_sub_thread_is_loaded_while_it_works_or_asks() {
    let phone = start(folder());
    family(&phone);
    let nested = |seq, id: &str, status| {
        let t = Thread {
            parent_id: Some(tid("w")),
            origin: Some(ThreadOrigin::Agent),
            status,
            ..thread(id, "p", 9)
        };
        phone.event(seq, Event::ThreadUpdated(t));
    };
    nested(11, "n1", ThreadStatus::Working);
    nested(12, "n2", ThreadStatus::NeedsYou);
    nested(13, "n3", ThreadStatus::Idle);
    phone.core.open("a".into());
    let asked = |phone: &Phone| -> Vec<String> {
        let all = pages(phone, Role::Assistant).into_iter();
        let mut all: Vec<_> = all
            .filter(|(id, n)| id.starts_with('n') && *n == PAGE)
            .collect();
        all.sort();
        all.into_iter().map(|(id, _)| id).collect()
    };
    assert_eq!(asked(&phone), ["n1", "n2"]);
    nested(14, "n3", ThreadStatus::Working);
    nested(15, "n3", ThreadStatus::NeedsYou);
    assert_eq!(asked(&phone), ["n3"], "once, as it works again");
}

#[test]
fn a_settled_sub_thread_whose_last_message_is_no_reply_loads_its_page() {
    let phone = start(folder());
    family(&phone);
    phone.core.open("a".into());
    let asked = pages(&phone, Role::System);
    let its: Vec<_> = asked.iter().filter(|(id, _)| id == "k").collect();
    assert_eq!(its, [&("k".to_owned(), 1), &("k".to_owned(), PAGE)]);
}

#[test]
fn a_kept_reply_is_enough_for_the_card_but_not_to_open_it() {
    let phone = start(folder());
    family(&phone);
    phone.core.open("a".into());
    pages(&phone, Role::Assistant);
    let phone = start(phone.stop());
    phone.at(10, 10);
    phone.hear(NetMsg::Online(None, vec![]));
    phone.core.open("a".into());
    phone.settled();
    assert!(pages(&phone, Role::Assistant).is_empty(), "nothing is new");
    assert_eq!(card(&phone, "k").line, "k 1");
    phone.core.open("k".into());
    assert_eq!(pages(&phone, Role::Assistant), [("k".to_owned(), PAGE)]);
    // A page that is kept is not put away for the reply alone.
    phone.core.leave();
    lock(&phone.core.inner).kept_online(true);
    phone.core.open("a".into());
    phone.settled();
    pages(&phone, Role::Assistant);
    let phone = start(phone.stop());
    phone.hear(gone());
    phone.core.open("k".into());
    phone.settled();
    assert_eq!(phone.says(), [format!("k {PAGE}")]);
}

/// All of "k" is on the disk, and its card was looked at since the app began.
fn k_is_kept() -> Phone {
    let phone = start(folder());
    family(&phone);
    phone.core.open("k".into());
    pages(&phone, Role::Assistant);
    start(phone.stop())
}

#[test]
fn an_old_copy_on_the_phone_does_not_stand_for_the_new_chat() {
    let phone = k_is_kept();
    // Too much has happened to say what: all that is kept may be old.
    family(&phone);
    phone.core.open("a".into());
    // What is kept is there before the computer answers.
    phone.settled();
    pages_at(&phone, Role::Assistant, 2);
    assert_eq!(card(&phone, "k").line, "k 1 no. 2");
    phone.core.open("k".into());
    phone.settled();
    assert_eq!(
        pages_at(&phone, Role::Assistant, 2),
        [("k".to_owned(), PAGE)]
    );
    assert_eq!(phone.says(), [format!("k {PAGE} no. 2")]);
}

#[test]
fn a_chat_that_is_kept_whole_opens_whole_without_the_computer() {
    let phone = k_is_kept();
    family(&phone);
    phone.core.open("a".into());
    // The computer answers before the storage does, or after.
    pages(&phone, Role::Assistant);
    phone.settled();
    pages(&phone, Role::Assistant);
    assert_eq!(card(&phone, "k").line.split(' ').next(), Some("k"));
    phone.hear(gone());
    phone.core.open("k".into());
    phone.settled();
    assert_eq!(phone.says(), [format!("k {PAGE}")]);
}

/// On Wi-Fi the timer goes off until nothing more is asked for. What was, in order.
fn in_the_background(phone: &Phone) -> Vec<String> {
    let mut all = Vec::new();
    for _ in 0..20 {
        let me = lock(&phone.core.inner);
        let conn = me.conn;
        drop(me);
        let fetch = crate::kept::Back::Fetch;
        let told: Arc<dyn Listener> = phone.told.clone();
        crate::kept::back(&phone.core.inner, &told, conn, fetch);
        let me = lock(&phone.core.inner);
        let keeps = |p: &&Pending| matches!(p, Pending::Keep(..));
        assert!(me.pending.values().filter(keeps).count() <= 1);
        drop(me);
        let asked = pages(phone, Role::Assistant);
        assert!(asked.iter().all(|(_, limit)| *limit == PAGE));
        all.extend(asked.into_iter().map(|(id, _)| id));
    }
    all
}

/// "a" over five settled ones, of which "k3" was last at work.
fn settled_family(phone: &Phone) {
    let mut list = snapshot(&["a", "k1", "k2", "k3", "k4", "k5"]);
    for (t, at) in list.threads[1..].iter_mut().zip([3, 4, 9, 2, 1]) {
        t.parent_id = Some(tid("a"));
        t.origin = Some(bunshn_protocol::ThreadOrigin::Agent);
        (t.settled_at, t.updated_at) = (Some(1), at);
    }
    phone.at(10, 10);
    phone.hear(NetMsg::Online(Some(list), vec![]));
}

#[test]
fn all_of_the_settled_ones_comes_in_the_background_on_wi_fi_only() {
    let phone = start(folder());
    settled_family(&phone);
    phone.core.open("a".into());
    // Nothing is fetched beside what the user waits for.
    *phone.told.6.lock().unwrap() = true;
    let conn = lock(&phone.core.inner).conn;
    let told: Arc<dyn Listener> = phone.told.clone();
    let fetch = crate::kept::Back::Fetch;
    crate::kept::back(&phone.core.inner, &told, conn, fetch);
    *phone.told.6.lock().unwrap() = false;
    let asked = pages(&phone, Role::Assistant);
    assert_eq!(asked.iter().filter(|(_, n)| *n == PAGE).count(), 1);
    assert!(in_the_background(&phone).is_empty(), "it would cost");
    *phone.told.6.lock().unwrap() = true;
    assert_eq!(in_the_background(&phone), ["k3", "k2", "k1", "k4", "k5"]);
    assert_eq!(card(&phone, "k3").line, "k3 1", "the card stays light");
    phone.hear(gone());
    phone.core.open("k5".into());
    phone.settled();
    assert_eq!(phone.says(), [format!("k5 {PAGE}")]);
}

#[test]
fn what_is_kept_and_did_not_change_is_not_fetched_again() {
    let phone = start(folder());
    settled_family(&phone);
    *phone.told.6.lock().unwrap() = true;
    phone.core.open("a".into());
    pages(&phone, Role::Assistant);
    assert_eq!(in_the_background(&phone).len(), 5);
    // Away for so long that nobody says what happened.
    let phone = start(phone.stop());
    *phone.told.6.lock().unwrap() = true;
    settled_family(&phone);
    phone.core.open("a".into());
    phone.settled();
    pages(&phone, Role::Assistant);
    assert!(in_the_background(&phone).is_empty(), "each ends the same");
    lock(&phone.core.inner).kept_online(true);
    phone.core.open("a".into());
    phone.settled();
    pages_at(&phone, Role::Assistant, 2);
    assert_eq!(in_the_background(&phone).len(), 5, "each says more");
}

#[test]
fn a_chat_in_memory_stays_whole_when_its_reply_comes() {
    let phone = start(folder());
    phone.core.keep_chats(false);
    family(&phone);
    phone.core.open("a".into());
    phone.core.open("k".into());
    pages(&phone, Role::Assistant);
    phone.core.leave();
    // The connection comes back.
    phone.hear(gone());
    family(&phone);
    lock(&phone.core.inner).load(true);
    pages_at(&phone, Role::Assistant, 2);
    assert_eq!(card(&phone, "k").line, "k 1 no. 2");
    phone.hear(gone());
    phone.core.open("k".into());
    assert_eq!(phone.says(), [format!("k {PAGE}")]);
}

#[test]
fn a_store_full_of_older_chats_still_takes_a_settled_one_whole() {
    let day = 24 * 60 * 60 * 1000;
    // Read before the settled one, or after it.
    for (read_at, whole) in [(-day, true), (day, false)] {
        let dir = read(&["b"]).stop();
        edit_list(&dir, |list| {
            list["chats"]["b"]["size"] = 15_800_000.into();
            list["chats"]["b"]["read"] = (now_ms() + read_at).into();
        });
        let phone = start(dir);
        *phone.told.6.lock().unwrap() = true;
        let mut list = snapshot(&["b", "a", "k"]);
        let k = &mut list.threads[2];
        k.parent_id = Some(tid("a"));
        k.origin = Some(bunshn_protocol::ThreadOrigin::Agent);
        k.settled_at = Some(1);
        phone.at(10, 10);
        phone.hear(NetMsg::Online(Some(list), vec![]));
        phone.core.open("a".into());
        pages(&phone, Role::Assistant);
        let asked = in_the_background(&phone);
        assert_eq!(asked.contains(&"k".to_owned()), whole);
        assert!(phone.files().contains(&"t-b.json".to_owned()));
        phone.hear(gone());
        phone.core.open("k".into());
        phone.settled();
        let limit = if whole { PAGE } else { 1 };
        assert_eq!(phone.says(), [format!("k {limit}")]);
    }
}
