//! Messages that wait until their server has them (`crate::waiting`).

use super::*;
use bunshn_protocol::{FileAt, Outgoing, Role, Shows};

const TAKES: EphemeralEvent = EphemeralEvent::TakesMessages { days: 30 };

/// A phone that keeps data, on a server that takes messages, with the thread "a" open.
fn phone() -> Phone {
    let phone = Phone::new(vec![]);
    phone.keeps();
    phone.hear(NetMsg::Ephemeral(TAKES));
    phone.core.open("a".into());
    phone.asked();
    phone
}

fn back(phone: &Phone) {
    phone.hear(NetMsg::Online(None, vec![]));
    phone.hear(NetMsg::Ephemeral(TAKES));
}

fn send(phone: &Phone, text: &str) {
    phone.core.typed(text.into());
    phone.core.send();
}

/// The messages it sent since the last look, each with the id of its request.
fn messages(phone: &Phone) -> Vec<(u64, Outgoing)> {
    let all = std::iter::from_fn(|| phone.requests.try_recv().ok());
    all.filter_map(|(id, req)| match req {
        Request::SendMessage(m) => Some((id, m)),
        _ => None,
    })
    .collect()
}

fn texts(all: &[(u64, Outgoing)]) -> Vec<&str> {
    all.iter().map(|(_, m)| &*m.message.text).collect()
}

fn answer(phone: &Phone, id: u64, reply: Result<Response, ProtoError>) {
    phone.hear(NetMsg::Response(id, reply));
}

#[test]
fn written_without_a_connection_they_go_in_order() {
    let phone = phone();
    phone.hear(gone());
    send(&phone, "one");
    send(&phone, "two");
    assert_eq!(phone.core.text(), "");
    assert!(messages(&phone).is_empty());
    back(&phone);
    let first = messages(&phone);
    assert_eq!(texts(&first), ["one"]);
    answer(&phone, first[0].0, Ok(Response::Ok));
    assert_eq!(texts(&messages(&phone)), ["two"]);
}

#[test]
fn a_lost_answer_sends_the_same_number() {
    let phone = phone();
    send(&phone, "one");
    let first = messages(&phone);
    assert_eq!(texts(&first), ["one"]);
    phone.hear(gone());
    assert_eq!(phone.core.text(), "");
    back(&phone);
    assert_eq!(messages(&phone)[0].1.id, first[0].1.id);
}

#[test]
fn an_older_server_gets_it_as_before() {
    let phone = Phone::new(vec![]);
    phone.core.open("a".into());
    let (_, id) = phone.asked();
    phone.hear(NetMsg::Response(id, Ok(Response::Ok)));
    send(&phone, "one");
    let (asked, _) = phone.asked();
    assert!(
        matches!(asked.last(), Some(Request::SendPrompt { text, .. }) if text == "one"),
        "{asked:?}"
    );
}

#[test]
fn a_refused_one_goes_back_without_overwriting() {
    let phone = phone();
    send(&phone, "one");
    let first = messages(&phone);
    phone.core.typed("typed since".into());
    let why = ProtoError {
        code: ErrorCode::BadRequest,
        message: "the thread was settled before this message arrived".into(),
    };
    answer(&phone, first[0].0, Err(why));
    assert_eq!(phone.core.text(), "one\ntyped since");
    assert_eq!(
        phone.chat().error,
        "the thread was settled before this message arrived"
    );
}

#[test]
fn one_of_a_deleted_thread_goes_to_a_new_one() {
    let phone = phone();
    phone.hear(gone());
    send(&phone, "one");
    back(&phone);
    messages(&phone);
    phone.hear(gone());
    phone.hear(NetMsg::Online(
        Some(Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![thread("b", "p", 1)],
            ..Default::default()
        }),
        vec![],
    ));
    phone.hear(NetMsg::Ephemeral(TAKES));
    assert!(messages(&phone).is_empty());
    phone.core.new_thread(Some("p".into()));
    assert_eq!(phone.core.text(), "one");
}

fn items(phone: &Phone) -> Vec<(String, String, bool)> {
    let of = |i| match i {
        Item::Waiting {
            text,
            line,
            take_back,
            ..
        } => Some((text, line, take_back)),
        _ => None,
    };
    phone.items().into_iter().filter_map(of).collect()
}

fn id_of_first(phone: &Phone) -> String {
    let of = |i| match i {
        Item::Waiting { id, .. } => Some(id),
        _ => None,
    };
    phone.items().into_iter().find_map(of).unwrap()
}

/// Android ends the app, and it starts again with what is on the disk.
fn restart(phone: Phone) -> Phone {
    let dir = phone.core.dir.clone();
    lock(&phone.core.inner).store = None;
    std::mem::forget(phone);
    let again = Phone::start(dir);
    again.keeps();
    again
}

#[test]
fn it_shows_why_it_waits_and_can_be_taken_back_until_it_left() {
    let phone = phone();
    send(&phone, "one");
    assert_eq!(items(&phone), [("one".into(), String::new(), false)]);
    phone.hear(gone());
    let checks = "Checks when connected".to_owned();
    assert_eq!(items(&phone), [("one".into(), checks.clone(), false)]);
    send(&phone, "two");
    let goes = "Goes when connected".to_owned();
    assert_eq!(items(&phone)[1], ("two".into(), goes, true));
    assert!(phone.chat().sends_offline);

    phone.core.typed("since".into());
    let mut two = phone.items().into_iter().filter_map(|i| match i {
        Item::Waiting { id, text, .. } if text == "two" => Some(id),
        _ => None,
    });
    phone.core.take_back(two.next_back().unwrap());
    assert_eq!(phone.core.text(), "two\nsince");
    assert_eq!(items(&phone), [("one".into(), checks, false)]);
    // One that left cannot.
    phone.core.take_back(id_of_first(&phone));
    assert_eq!(items(&phone).len(), 1);
}

#[test]
fn it_is_kept_over_a_restart_with_its_files() {
    let phone = phone();
    phone.hear(gone());
    phone.attach(vec![phone.picked("a.log", 5, false)]);
    send(&phone, "look");
    assert!(phone.chat().files.is_empty());

    let again = restart(phone);
    again.hear(NetMsg::Online(
        Some(Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![thread("a", "p", 2)],
            ..Default::default()
        }),
        vec![],
    ));
    again.core.open("a".into());
    assert_eq!(items(&again).len(), 1);
    again.hear(NetMsg::Ephemeral(TAKES));
    let (id, name, bytes) = again.upload();
    assert_eq!((&*name, bytes.len()), ("a.log", 5));
    again.uploaded(id, "up1");
    let sent = messages(&again);
    assert_eq!(texts(&sent), ["look"]);
    assert_eq!(sent[0].1.message.files[0].at, FileAt::Upload("up1".into()));
    answer(&again, sent[0].0, Ok(Response::Ok));
    assert!(items(&again).is_empty());
}

#[test]
fn a_file_of_one_that_is_taken_back_is_in_the_box_again() {
    let phone = phone();
    phone.hear(gone());
    phone.attach(vec![phone.picked("a.log", 5, false)]);
    send(&phone, "look");
    phone.core.take_back(id_of_first(&phone));
    assert_eq!(phone.core.text(), "look");
    assert_eq!(phone.lines()[0].0, "a.log");
}

#[test]
fn a_new_thread_takes_one_message_until_it_is_made() {
    let phone = phone();
    phone.hear(gone());
    phone.core.new_thread(Some("p".into()));
    send(&phone, "first");
    send(&phone, "second");
    assert_eq!(phone.core.text(), "second");
    assert_eq!(items(&phone).len(), 1);
    // Without text in its box it is still in the list.
    phone.core.typed(String::new());
    let listed = phone.core.threads(false, false, false);
    let first = |i: &ListItem| matches!(i, ListItem::Unsent { text, .. } if text == "first");
    assert!(listed.iter().any(first), "{listed:?}");
}

#[test]
fn how_the_user_reads_goes_with_it() {
    let phone = phone();
    phone.core.reads_as(Detail::Minimal, true);
    send(&phone, "one");
    let reads = messages(&phone)[0].1.reads;
    assert_eq!((reads.shows, reads.aloud), (Shows::Minimal, true));
}

#[test]
fn a_command_of_bunshn_does_not_wait() {
    let phone = phone();
    phone.hear(gone());
    send(&phone, "/goal green tests");
    assert_eq!(phone.core.text(), "/goal green tests");
    assert_eq!(phone.chat().error, "/goal needs a connection.");
}

fn asks(phone: &Phone, thread: &str, say: &str, questions: bool) {
    phone.hear(NetMsg::Event(Event::MessageAppended {
        thread_id: tid(thread),
        role: Role::Assistant,
        text: say.into(),
        message_id: None,
    }));
    phone.hear(NetMsg::Event(Event::ApprovalRequested {
        thread_id: tid(thread),
        approval_id: ApprovalId("x".into()),
        call_id: None,
        tool_name: "Bash".into(),
        input_summary: "cargo test".into(),
        input_json: r#"{"command":"cargo test"}"#.into(),
    }));
    if questions {
        phone.hear(NetMsg::Event(Event::QuestionAsked {
            thread_id: tid(thread),
            approval_id: ApprovalId("x".into()),
            questions: vec![bunshn_protocol::Question {
                header: String::new(),
                question: "Which?".into(),
                options: Vec::new(),
                multi_select: false,
                allow_other: true,
            }],
        }));
    }
}

#[test]
fn a_permission_comes_with_the_agents_last_sentence() {
    let says = |questions| {
        let phone = phone();
        let (_, said) = (
            phone.asked(),
            "The tests need a **fresh** folder, and this one is not. I will now delete `old/build`, which they fill again.",
        );
        asks(&phone, "a", said, questions);
        let of = |i| match i {
            Item::Asks { ask } => Some(ask.says),
            _ => None,
        };
        phone.items().into_iter().find_map(of).unwrap()
    };
    assert_eq!(
        says(false),
        "I will now delete old/build, which they fill again."
    );
    assert_eq!(says(true), "");
}

#[test]
fn an_older_server_gets_what_waited_since_before_the_app_started() {
    let phone = phone();
    phone.hear(gone());
    send(&phone, "one");
    let again = restart(phone);
    again.hear(NetMsg::Online(
        Some(Snapshot {
            projects: vec![project("p", "Shop")],
            threads: vec![thread("a", "p", 2)],
            ..Default::default()
        }),
        vec![],
    ));
    again.asked();
    again.hear(NetMsg::Response(0, Ok(Response::Ok)));
    let (asked, _) = again.asked();
    let sent = |r: &Request| matches!(r, Request::SendPrompt { text, .. } if text == "one");
    assert!(asked.iter().any(sent), "{asked:?}");
}
