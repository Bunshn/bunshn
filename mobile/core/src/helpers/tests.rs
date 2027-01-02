use bunshn_protocol::{
    EphemeralEvent, Event, HelperNow, HelperSteps, Message, Role, ThreadStatus, ToolCall,
};

use super::*;
use crate::model::tests::tid;
use crate::net::NetMsg;
use crate::tests::{Phone, step, turns};
use crate::work::Worker;

/// The thread "a" at work with the helpers `calls`, on the screen.
fn phone(announced: bool, calls: &[&str]) -> Phone {
    let phone = Phone::new(vec![]);
    if announced {
        phone.hear(NetMsg::Ephemeral(EphemeralEvent::ShowsHelpers));
    }
    phone.hear(turns("a", ThreadStatus::Working));
    phone.core.open("a".into());
    for call in calls {
        let input = format!(r#"{{"description":"Look at {call}"}}"#);
        phone.hear(step("a", call, "Task", &input));
    }
    phone.core.reading(true);
    phone
}

fn now(call: &str, line: &str, rev: u64) -> NetMsg {
    NetMsg::Ephemeral(EphemeralEvent::HelperChanged {
        thread_id: tid("a"),
        helper: HelperNow {
            call_id: call.into(),
            line: line.into(),
            // Of these the steps are "Reading".
            said: !line.starts_with('R') && !line.starts_with("Looking"),
            rev,
        },
    })
}

fn steps(said: &str, did: &str) -> Response {
    let message = |id, role, text: &str| Message {
        id,
        thread_id: tid("a"),
        role,
        text: text.into(),
        created_at: id,
        message_id: None,
    };
    Response::Helper(HelperSteps {
        messages: vec![
            message(1, Role::User, "Find it"),
            message(2, Role::Assistant, said),
        ],
        tool_calls: vec![ToolCall {
            thread_id: tid("a"),
            call_id: did.into(),
            name: "Read".into(),
            input_summary: "a.txt".into(),
            input_json: "{}".into(),
            ok: Some(true),
            output_excerpt: Some("found".into()),
            after_message_id: 2,
            started_at: 3,
            finished_at: Some(4),
        }],
        rev: 7,
        cut: false,
    })
}

/// The requests about helpers since the last look, with their ids.
fn asked(phone: &Phone) -> Vec<(u64, Request)> {
    let all = std::iter::from_fn(|| phone.requests.try_recv().ok());
    let its = |(_, r): &(u64, Request)| {
        matches!(r, Request::GetHelpers { .. } | Request::GetHelper { .. })
    };
    all.filter(its).collect()
}

fn answer(phone: &Phone, id: u64, reply: Response) {
    phone.hear(NetMsg::Response(id, Ok(reply)));
}

fn row(phone: &Phone, call: &str) -> Worker {
    let mut all = phone.items().into_iter().flat_map(|i| match i {
        Item::Workers { rows } => rows,
        _ => Vec::new(),
    });
    all.find(|w| w.id == call).unwrap()
}

/// What the chat on screen says and did, in order.
fn shown(phone: &Phone) -> Vec<String> {
    let chat = phone.core.chat(Detail::Minimal).unwrap();
    let all = chat.items.into_iter().filter_map(|i| match i.item {
        Item::User { text, .. } | Item::Assistant { text, .. } => Some(text),
        Item::Line { parts, .. } => Some(parts.into_iter().map(|p| p.name).collect()),
        _ => None,
    });
    all.collect()
}

#[test]
fn the_row_says_what_its_helper_does_and_ends_with_its_last_message() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Reading a.txt", 1));
    assert_eq!(row(&phone, "h").line, "Reading a.txt");
    phone.hear(now("h", "It is in a.txt", 2));
    phone.hear(NetMsg::Event(Event::ToolCallFinished {
        thread_id: tid("a"),
        call_id: "h".into(),
        ok: true,
        output_excerpt: "agentId: 1".into(),
    }));
    assert_eq!(row(&phone, "h").line, "It is in a.txt");
}

#[test]
fn an_open_helper_shows_its_steps_and_back_stops_asking() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Reading", 1));
    asked(&phone);
    phone.core.open_helper("a".into(), "h".into());
    let [(id, Request::GetHelper { after: 0, .. })] = asked(&phone)[..] else {
        panic!("not asked");
    };
    answer(&phone, id, steps("Looking", "r"));
    assert_eq!(shown(&phone), ["Find it", "Looking", "a.txt"]);
    let chat = phone.chat();
    assert_eq!((&*chat.title, chat.thread_id), ("Look at h", "a".into()));
    assert!(chat.helper.is_some());
    assert_eq!(phone.core.step("r".into()).unwrap().target, "a.txt");
    phone.hear(now("h", "Reading b.txt", 8));
    let [(id, Request::GetHelper { after: 7, .. })] = asked(&phone)[..] else {
        panic!("not asked again");
    };
    phone.core.leave();
    assert_eq!(phone.chat().thread_id, "a");
    assert!(phone.chat().helper.is_none());
    answer(&phone, id, steps("Late", "r"));
    phone.hear(now("h", "Reading c.txt", 9));
    assert_eq!(asked(&phone), []);
}

#[test]
fn a_computer_that_did_not_announce_it_is_asked_nothing_of_helpers() {
    let phone = phone(false, &["h"]);
    phone.hear(now("h", "Reading", 1));
    assert!(!row(&phone, "h").opens);
    phone.core.open_helper("a".into(), "h".into());
    assert_eq!(asked(&phone), []);
}

#[test]
fn two_helpers_do_not_mix() {
    let phone = phone(true, &["h", "i"]);
    phone.hear(now("h", "one", 1));
    phone.hear(now("i", "two", 1));
    assert_eq!(
        (row(&phone, "h").line, row(&phone, "i").line),
        ("one".into(), "two".into())
    );
    asked(&phone);
    phone.core.open_helper("a".into(), "h".into());
    let of_h = asked(&phone)[0].0;
    phone.core.leave();
    phone.core.open_helper("a".into(), "i".into());
    let of_i = asked(&phone)[0].0;
    answer(&phone, of_h, steps("Of h", "r"));
    assert_eq!(shown(&phone), Vec::<String>::new());
    answer(&phone, of_i, steps("Of i", "s"));
    assert_eq!(shown(&phone)[1], "Of i");
}

#[test]
fn a_helper_without_steps_does_not_open() {
    let phone = phone(true, &["h"]);
    assert!(!row(&phone, "h").opens);
    phone.hear(now("h", "Reading", 1));
    assert!(row(&phone, "h").opens);
}

#[test]
fn helpers_are_listed_as_a_thread_opens_and_after_a_reconnect() {
    let phone = phone(true, &["h"]);
    let lists = |all: Vec<(u64, Request)>| {
        let its = |(_, r): &&(u64, Request)| matches!(r, Request::GetHelpers { .. });
        all.iter().filter(its).count()
    };
    assert_eq!(lists(asked(&phone)), 1);
    phone.hear(crate::tests::gone());
    phone.hear(NetMsg::Online(None, vec![]));
    assert_eq!(lists(asked(&phone)), 0);
    phone.hear(NetMsg::Ephemeral(EphemeralEvent::ShowsHelpers));
    assert_eq!(lists(asked(&phone)), 1);
}

#[test]
fn an_open_helper_closes_when_its_thread_is_deleted() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Reading", 1));
    phone.core.open_helper("a".into(), "h".into());
    phone.hear(NetMsg::Event(Event::ThreadDeleted {
        thread_id: tid("a"),
    }));
    assert!(phone.core.chat(Detail::Minimal).is_none());
}

#[test]
fn nothing_is_asked_in_the_background() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Reading", 1));
    phone.core.open_helper("a".into(), "h".into());
    answer(
        &phone,
        asked(&phone).pop().unwrap().0,
        steps("Looking", "r"),
    );
    phone.core.reading(false);
    phone.hear(now("h", "Reading b.txt", 8));
    assert_eq!(asked(&phone), []);
    phone.core.reading(true);
    assert_eq!(asked(&phone).len(), 1);
}

/// Nothing is followed while the app is closed, so what changed then is asked for.
#[test]
fn helpers_are_asked_for_again_as_the_app_comes_back() {
    let phone = phone(true, &["h"]);
    assert_eq!(asked(&phone).len(), 1);
    phone.core.shown(false);
    phone.core.shown(true);
    let again = asked(&phone);
    assert!(matches!(&again[..], [(_, Request::GetHelpers { .. })]));
}

#[test]
fn back_from_a_helper_of_a_helper_goes_up_one() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Looking", 1));
    phone.hear(now("n", "Reading", 1));
    phone.core.open_helper("a".into(), "h".into());
    let Response::Helper(mut its) = steps("Looking", "n") else {
        unreachable!()
    };
    its.tool_calls[0].name = "Task".into();
    answer(
        &phone,
        asked(&phone).pop().unwrap().0,
        Response::Helper(its),
    );
    assert!(row(&phone, "n").opens);
    phone.core.open_helper("a".into(), "n".into());
    phone.core.leave();
    assert_eq!(phone.chat().title, "Look at h");
}

#[test]
fn the_end_of_a_helper_of_a_helper_shows_while_it_is_open() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Looking", 1));
    phone.hear(now("n", "Reading", 1));
    phone.core.open_helper("a".into(), "h".into());
    let inner = |ok| {
        let Response::Helper(mut its) = steps("Looking", "n") else {
            unreachable!()
        };
        (its.tool_calls[0].name, its.tool_calls[0].ok) = ("Task".into(), ok);
        Response::Helper(its)
    };
    answer(&phone, asked(&phone).pop().unwrap().0, inner(None));
    phone.core.open_helper("a".into(), "n".into());
    let opened = asked(&phone);
    let ids = |all: &[(u64, Request)]| {
        let its = |(_, r): &(u64, Request)| match r {
            Request::GetHelper { call_id, .. } => call_id.clone(),
            r => panic!("{r:?}"),
        };
        all.iter().map(its).collect::<Vec<_>>()
    };
    // Both are caught up; then the one below changes.
    assert_eq!(ids(&opened), ["n", "h"]);
    answer(&phone, opened[1].0, inner(None));
    phone.hear(now("h", "Reading", 8));
    let first = asked(&phone);
    assert_eq!(ids(&first), ["h"]);
    // Again before its answer: one more question after it.
    phone.hear(now("h", "Writing", 9));
    assert_eq!(asked(&phone), []);
    answer(&phone, first[0].0, inner(Some(true)));
    assert_eq!(ids(&asked(&phone)), ["h"]);
    let header = phone.chat().helper.unwrap();
    assert_eq!(header.state, crate::work::WorkerState::Done);
}

#[test]
fn the_words_of_a_helper_name_no_files() {
    let phone = phone(true, &["h"]);
    phone.hear(now("h", "Reading", 1));
    phone.core.open_helper("a".into(), "h".into());
    let said = bunshn_protocol::with_attachments(&["/p/a.png".to_owned()], "Look");
    let Response::Helper(mut its) = steps("Looking", "r") else {
        unreachable!()
    };
    its.messages[0].text = said.clone();
    let id = asked(&phone).pop().unwrap().0;
    answer(&phone, id, Response::Helper(its));
    let items = phone.chat().items;
    let user = items.into_iter().find_map(|i| match i.item {
        Item::User { text, files, .. } => Some((text, files.len())),
        _ => None,
    });
    assert_eq!(user, Some((said, 0)));
}
