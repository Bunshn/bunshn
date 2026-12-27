//! The search over all computers (`search`), and the open chat before its end (`around`).

use bunshn_protocol::ThreadPart;
use bunshn_protocol::{AboutHit, FoundMessage, MessageHit, SearchResults, Snippet, ThreadHits};

use super::*;
use crate::search::{Mark, Results};

/// The thread "a" has this many messages.
const ALL: i64 = 1000;

fn snippet(text: &str) -> Snippet {
    let at = text.find("needle").unwrap() as u32;
    Snippet {
        text: text.into(),
        marks: vec![(at, at + 6)],
    }
}

fn in_messages(id: &str, at: i64, text: &str) -> ThreadHits {
    ThreadHits {
        thread_id: tid(id),
        about: None,
        messages: vec![MessageHit {
            id: 7,
            role: Role::User,
            created_at: at,
            snippet: snippet(text),
        }],
    }
}

fn found(threads: Vec<ThreadHits>) -> Response {
    Response::Search(SearchResults {
        threads,
        more: false,
        indexing: false,
    })
}

pub type Asks = smol::channel::Receiver<(u64, Request)>;

/// The next search that a computer is asked for.
fn search_of(requests: &Asks) -> (u64, String) {
    loop {
        if let (id, Request::Search { query }) = requests.recv_blocking().unwrap() {
            return (id, query);
        }
    }
}

/// A connection to the computer beside the one in use.
pub fn beside(phone: &Phone, computer: &str, msg: NetMsg) -> Asks {
    let (net, requests, _) = Net::queue();
    let watch = Watch::new(net, 7);
    lock(&phone.core.inner)
        .watches
        .insert(computer.into(), watch);
    hear_beside(phone, computer, msg);
    requests
}

pub fn hear_beside(phone: &Phone, computer: &str, msg: NetMsg) {
    let core = &phone.core;
    watch::on_watch(&core.inner, &core.listener, &core.dir, 7, computer, msg);
}

pub fn listed(threads: Vec<Thread>) -> NetMsg {
    let snapshot = Snapshot {
        projects: vec![project("p", "Site")],
        threads,
        ..Default::default()
    };
    NetMsg::Online(Some(snapshot), vec![])
}

fn ids(r: &Results) -> Vec<&str> {
    r.hits.iter().map(|h| &*h.thread_id).collect()
}

#[test]
fn every_computer_is_searched_and_each_puts_in_what_it_finds() {
    let (phone, [a, b]) = two();
    let other = beside(&phone, &b, listed(vec![thread("x", "p", 1)]));
    let core = &phone.core;
    std::thread::scope(|s| {
        let search = s.spawn(|| smol::block_on(core.search(" needle ".into())));
        let (id, query) = search_of(&other);
        assert_eq!(query, "needle");
        let reply = found(vec![in_messages("x", 5, "Grüße 🎉 needle here")]);
        hear_beside(&phone, &b, NetMsg::Response(id, Ok(reply)));
        // The one in use has not answered yet.
        while ids(&core.results()).is_empty() {
            std::thread::yield_now();
        }
        let r = core.results();
        assert!(r.waiting && r.away.is_empty());
        assert_eq!(r.hits[0].computer, b);
        let line = &r.hits[0].lines[0];
        assert_eq!(
            (line.message, &*line.text),
            (Some(7), "You: Grüße 🎉 needle here")
        );
        // In the units that the screen counts in, not bytes.
        assert_eq!(line.marks, [Mark { from: 14, to: 20 }]);

        let (id, _) = search_of(&phone.requests);
        let named = ThreadHits {
            about: Some(AboutHit {
                part: ThreadPart::Title,
                snippet: snippet("needle"),
            }),
            messages: vec![],
            ..in_messages("a", 0, "needle")
        };
        let gone = in_messages("nobody knows it", 99, "needle");
        let reply = found(vec![named, in_messages("b", 9, "a needle"), gone]);
        phone.hear(NetMsg::Response(id, Ok(reply)));
        search.join().unwrap();
    });
    let r = core.results();
    // The newest first, whichever computer has it.
    assert_eq!(ids(&r), ["b", "x", "a"]);
    assert_eq!(r.hits[2].computer, a);
    assert!(!r.waiting && r.away.is_empty());
    // One of a thread that is not known here is not shown, which is said.
    assert_eq!(r.note, "Only the newest matches");
    assert_eq!(
        (&*r.hits[1].place, &*r.hits[1].age),
        ("Site · 127.0.0.1", "")
    );
}

#[test]
fn a_computer_that_cannot_be_searched_is_named_and_its_titles_are() {
    let (phone, [_, b]) = two();
    let titled = Thread {
        title: "The needle".into(),
        ..thread("x", "p", 1)
    };
    let _other = beside(&phone, &b, listed(vec![titled, thread("y", "p", 1)]));
    let core = &phone.core;
    let look = |link: Link| {
        hear_beside(&phone, &b, NetMsg::Offline(link));
        std::thread::scope(|s| {
            let search = s.spawn(|| smol::block_on(core.search("needle".into())));
            let (id, _) = search_of(&phone.requests);
            phone.hear(NetMsg::Response(id, Ok(found(vec![]))));
            search.join().unwrap();
        });
        let r = core.results();
        assert_eq!(ids(&r), ["x"]);
        assert_eq!(r.hits[0].marks, [Mark { from: 4, to: 10 }]);
        assert!(r.hits[0].lines.is_empty() && !r.waiting);
        r.away
    };
    let why = "gone".into();
    let asleep = look(Link::Offline { why });
    assert!(asleep[0].ends_with(" is away: not searched"), "{asleep:?}");
    let old = look(Link::OldComputer);
    assert!(
        old[0].ends_with(" needs an update: not searched"),
        "{old:?}"
    );
}

#[test]
fn an_answer_to_what_was_typed_before_is_not_shown() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    std::thread::scope(|s| {
        let first = s.spawn(|| smol::block_on(core.search("needle".into())));
        let (old, _) = search_of(&phone.requests);
        let second = s.spawn(|| smol::block_on(core.search("needles".into())));
        let (new, _) = search_of(&phone.requests);
        let late = found(vec![in_messages("a", 1, "needle")]);
        phone.hear(NetMsg::Response(old, Ok(late)));
        first.join().unwrap();
        assert!(ids(&core.results()).is_empty());
        let reply = found(vec![in_messages("b", 1, "needles")]);
        phone.hear(NetMsg::Response(new, Ok(reply)));
        second.join().unwrap();
        assert_eq!(ids(&core.results()), ["b"]);
    });
    // One letter finds too much: nothing is asked.
    smol::block_on(core.search("n".into()));
    assert!(core.results().hits.is_empty() && !core.results().waiting);
    assert!(
        !phone
            .asked()
            .0
            .iter()
            .any(|r| matches!(r, Request::Search { .. }))
    );
}

#[test]
fn a_search_can_be_spoken_with_no_chat_open() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    std::thread::scope(|s| {
        let pcm = vec![1; 3200];
        let said = s.spawn(|| smol::block_on(core.write_down(pcm, Polish::Verbatim, "".into())));
        let id = loop {
            if let (id, Request::Transcribe { .. }) = phone.requests.recv_blocking().unwrap() {
                break id;
            }
        };
        let words = Response::Text("Network failure".into());
        phone.hear(NetMsg::Response(id, Ok(words)));
        assert_eq!(said.join().unwrap().unwrap(), "Network failure");
    });
}

/// Message 500 says "needle" in a line of its own, and so does 900.
fn says(id: i64) -> String {
    match id {
        500 | 900 => format!("A needle in {id}"),
        _ => format!("Message {id}"),
    }
}

impl Phone {
    /// Answer what it asks as a computer does that has all messages. What was asked for.
    fn has_all(&self) -> Vec<Request> {
        let mut all = Vec::new();
        while let Ok((id, req)) = self.requests.try_recv() {
            let reply = match &req {
                Request::GetTimelinePage { before, limit, .. } => {
                    let to = before.unwrap_or(ALL + 1) - 1;
                    part((to + 1 - i64::from(*limit)).max(1), to)
                }
                Request::GetTimelineAround { at, .. } if *at > ALL => Err(ProtoError {
                    code: ErrorCode::NotFound,
                    message: "no such message".into(),
                }),
                Request::GetTimelineAround {
                    at, before, after, ..
                } => part(
                    (at - i64::from(*before)).max(1),
                    (at + i64::from(*after)).min(ALL),
                ),
                Request::FindInThread { .. } => {
                    let one = |id| FoundMessage { id, count: 1 };
                    Ok(Response::Found(vec![one(500), one(900)]))
                }
                Request::GetTurns { .. } => Ok(Response::Turns(vec![])),
                _ => Ok(Response::Ok),
            };
            self.hear(NetMsg::Response(id, reply));
            all.push(req);
        }
        all
    }

    fn texts(&self) -> Vec<String> {
        let text = |i| match i {
            Item::Assistant { text, .. } => Some(text),
            Item::User { text, .. } => Some(text),
            _ => None,
        };
        self.items().into_iter().filter_map(text).collect()
    }

    /// What the item that was gone to says.
    fn spot(&self) -> String {
        let chat = self.chat();
        let all: Vec<_> = chat.items.iter().filter(|i| i.key == chat.spot).collect();
        assert_eq!(all.len(), 1, "{:?}", chat.spot);
        format!("{:?}", all[0].item)
    }
}

fn part(from: i64, to: i64) -> Result<Response, ProtoError> {
    let message = |id| Message {
        thread_id: tid("a"),
        created_at: id * 10,
        ..crate::model::tests::msg(id, Role::Assistant, &says(id))
    };
    Ok(Response::TimelinePage {
        timeline: Timeline {
            messages: (from..=to).map(message).collect(),
            ..Default::default()
        },
        more: from > 1,
        users_before: 0,
    })
}

#[test]
fn a_result_opens_the_chat_at_its_message_and_leads_back_to_the_end() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    lock(&core.inner).search.look_for("needle");
    core.open_hit("a".into(), Some(500));
    phone.has_all();
    let chat = phone.chat();
    assert!(chat.part > 0 && chat.newer == Some(540) && chat.went == 1);
    assert!(phone.spot().contains("A needle in 500"));
    let texts = phone.texts();
    assert_eq!((&*texts[0], texts.len()), ("Message 460", 81));

    // What comes in goes to the end, not behind this part.
    let last = "A new one";
    phone.hear(said("a", last, None));
    assert_eq!(phone.texts().len(), 81);

    // Both ways, with nothing twice and nothing left out.
    core.earlier();
    core.later();
    phone.has_all();
    let texts = phone.texts();
    let first = 540 - texts.len() as i64 + 1 + i64::from(PAGE);
    let all: Vec<_> = (first..=540 + i64::from(PAGE)).map(says).collect();
    assert_eq!(texts, all);
    assert!(first < 460 && phone.spot().contains("A needle in 500"));

    core.latest();
    let chat = phone.chat();
    assert_eq!((chat.part, chat.newer), (0, None));
    assert_eq!(phone.texts().last().unwrap(), last);
}

#[test]
fn a_part_that_is_read_to_its_end_has_nothing_behind_it() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    core.open_hit("a".into(), Some(850));
    phone.has_all();
    for last in [890, 990] {
        assert_eq!(phone.chat().newer, Some(last));
        core.later();
        phone.has_all();
    }
    assert_eq!(phone.chat().newer, None);
    assert_eq!(phone.texts().last().unwrap(), &says(ALL));
}

#[test]
fn a_result_near_the_end_needs_no_part() {
    let phone = Phone::new(vec![]);
    phone.core.open_hit("a".into(), Some(ALL - 45));
    phone.has_all();
    assert_eq!(phone.chat().part, 0);
    assert!(phone.spot().contains(&says(ALL - 45)));
}

#[test]
fn a_result_of_a_computer_that_was_just_switched_to_waits_for_its_list() {
    let phone = Phone::start(folder());
    let core = &phone.core;
    core.open_hit("a".into(), Some(500));
    assert!(phone.has_all().is_empty() && core.chat(Detail::ShowAll).is_none());
    let snapshot = Snapshot {
        projects: vec![project("p", "Shop")],
        threads: vec![thread("a", "p", 2)],
        ..Default::default()
    };
    phone.hear(NetMsg::Online(Some(snapshot), vec![]));
    phone.has_all();
    assert!(phone.spot().contains("A needle in 500"));
}

#[test]
fn a_message_that_is_gone_leaves_the_end_and_says_so() {
    let phone = Phone::new(vec![]);
    phone.core.open_hit("a".into(), Some(ALL + 5));
    phone.has_all();
    let chat = phone.chat();
    assert_eq!((chat.part, &*chat.spot), (0, ""));
    assert_eq!(chat.error, "That message is not there any more.");
}

/// The requests of `phone` that go through all messages of a chat.
fn seeks(phone: &Phone) -> usize {
    let seek = |r: &&Request| {
        matches!(
            r,
            Request::GetTimelineAround { .. } | Request::FindInThread { .. }
        )
    };
    phone.asked().0.iter().filter(seek).count()
}

#[test]
fn a_message_that_ends_the_connection_is_asked_for_once() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    core.open_hit("a".into(), Some(500));
    assert_eq!(seeks(&phone), 1);
    for _ in 0..2 {
        phone.hear(gone());
        phone.hear(NetMsg::Online(None, vec![]));
        assert_eq!(seeks(&phone), 0);
    }
    let chat = phone.chat();
    assert_eq!((chat.part, &*chat.spot), (0, ""));
    assert_eq!(chat.error, "Could not open that message. Try again.");
    // Tapped again, it is.
    core.open_hit("a".into(), Some(500));
    phone.has_all();
    assert!(phone.spot().contains("A needle in 500"));

    core.find("needle".into());
    assert_eq!(seeks(&phone), 1);
    phone.hear(gone());
    phone.hear(NetMsg::Online(None, vec![]));
    assert_eq!(seeks(&phone), 0);
    assert!(!core.found().waiting);
    assert_eq!(phone.chat().error, "Could not search this chat. Try again.");
}

#[test]
fn a_result_tapped_while_the_computer_is_away_waits_for_it() {
    let phone = Phone::new(vec![]);
    phone.hear(gone());
    phone.core.open_hit("a".into(), Some(500));
    assert_eq!((seeks(&phone), &*phone.chat().error), (0, ""));
    phone.hear(NetMsg::Online(None, vec![]));
    phone.has_all();
    assert!(phone.spot().contains("A needle in 500"));
}

/// Search with an answer of thread "a" from the computer in use and "x" from the other.
fn both_found(phone: &Phone, b: &str, other: &Asks) {
    let core = &phone.core;
    std::thread::scope(|s| {
        let search = s.spawn(|| smol::block_on(core.search("needle".into())));
        let (id, _) = search_of(other);
        let reply = found(vec![in_messages("x", 5, "needle")]);
        hear_beside(phone, b, NetMsg::Response(id, Ok(reply)));
        let (id, _) = search_of(&phone.requests);
        let reply = found(vec![in_messages("a", 9, "needle")]);
        phone.hear(NetMsg::Response(id, Ok(reply)));
        search.join().unwrap();
    });
    assert_eq!(ids(&core.results()), ["a", "x"]);
}

#[test]
fn nothing_found_on_a_computer_stays_when_it_is_unpaired() {
    let (phone, [_, b]) = two();
    let other = beside(&phone, &b, listed(vec![thread("x", "p", 1)]));
    both_found(&phone, &b, &other);
    phone.core.forget(b);
    assert_eq!(ids(&phone.core.results()), ["a"]);
    // Nor while the next search is on its way.
    let mut next = Box::pin(phone.core.search("needles".into()));
    assert!(smol::block_on(smol::future::poll_once(&mut next)).is_none());
    assert_eq!(ids(&phone.core.results()), ["a"]);
}

#[test]
fn nothing_found_on_a_computer_stays_when_it_knows_the_phone_no_more() {
    let (phone, [_, b]) = two();
    let other = beside(&phone, &b, listed(vec![thread("x", "p", 1)]));
    both_found(&phone, &b, &other);
    for _ in 0..2 {
        phone.hear(NetMsg::Offline(Link::Unknown));
    }
    assert_eq!(ids(&phone.core.results()), ["x"]);
    for _ in 0..2 {
        hear_beside(&phone, &b, NetMsg::Offline(Link::Unknown));
    }
    assert!(phone.core.results().hits.is_empty());
}

#[test]
fn a_search_that_waits_is_not_unsent_work() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    phone.hear(gone());
    let mut search = Box::pin(core.search("needle".into()));
    assert!(smol::block_on(smol::future::poll_once(&mut search)).is_none());
    assert_eq!(lock(&core.inner).asks_wait.len(), 1);
    assert!(!core.has_unsent("aa".repeat(32)));
    // It goes on when the computer is back.
    phone.hear(NetMsg::Online(None, vec![]));
    assert!(smol::block_on(smol::future::poll_once(&mut search)).is_none());
    search_of(&phone.requests);
}

#[test]
fn looking_in_a_chat_goes_from_match_to_match() {
    let phone = Phone::new(vec![]);
    let core = &phone.core;
    core.open("a".into());
    phone.has_all();
    core.find("needle".into());
    assert!(core.found().waiting);
    phone.has_all();
    let at = |at, of| crate::around::FindAt {
        at,
        of,
        waiting: false,
    };
    assert_eq!(core.found(), at(1, 2));
    assert!(phone.spot().contains("in 900"));
    core.find_next(true);
    phone.has_all();
    assert_eq!(core.found(), at(2, 2));
    assert!(phone.spot().contains("in 500"));
    // There is none before it.
    core.find_next(true);
    assert_eq!(core.found(), at(2, 2));
    core.find_next(false);
    phone.has_all();
    assert!(phone.spot().contains("in 900"));
    core.find(String::new());
    assert_eq!((core.found(), &*phone.chat().spot), (at(0, 0), ""));
    // The next chat has none of it.
    core.find("needle".into());
    phone.has_all();
    core.leave();
    core.open("b".into());
    assert_eq!((core.found(), phone.chat().part), (at(0, 0), 0));
}

#[test]
fn a_part_shows_the_cards_about_notes_and_what_becomes_of_them() {
    use bunshn_protocol::{CardState, NOTE, NoteAct, NoteCard, NoteScope};
    let phone = Phone::new(vec![]);
    let card = |state| NoteCard {
        id: 3,
        note: 7,
        scope: NoteScope::You,
        act: NoteAct::Added,
        state,
        why: None,
        title: "Likes tea".into(),
        text: "Green".into(),
        files: vec![],
        version: 1,
    };
    phone.core.open_hit("a".into(), Some(500));
    while let Ok((id, req)) = phone.requests.try_recv() {
        if let Request::GetTimelineAround { .. } = req {
            let mut page = part(460, 540);
            if let Ok(Response::TimelinePage { timeline, .. }) = &mut page {
                timeline.messages[45].message_id = Some(format!("{NOTE}3"));
                timeline.messages[45].role = Role::System;
                timeline.notes = vec![card(CardState::Applied)];
            }
            phone.hear(NetMsg::Response(id, page));
        }
    }
    let over = || {
        let memo = |i| match i {
            Item::Memo { memo } => Some(memo.over),
            _ => None,
        };
        phone
            .items()
            .into_iter()
            .filter_map(memo)
            .collect::<Vec<_>>()
    };
    assert!(phone.chat().part > 0);
    assert_eq!(over(), [false]);
    let thread_id = tid("a");
    let card = card(CardState::Declined);
    phone.hear(NetMsg::Event(Event::NoteChanged { thread_id, card }));
    assert_eq!(over(), [true]);
}
