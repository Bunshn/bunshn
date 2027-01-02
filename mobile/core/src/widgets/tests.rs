use bunshn_client::widgets::of_thread;
use bunshn_protocol::{ErrorCode, Event, ProtoError, Widget as Wire, Widgets as Answer};
use serde_json::json;

use super::*;
use crate::Link;
use crate::model::tests::tid;
use crate::net::NetMsg;
use crate::tests::Phone;

/// The requests about widgets since the last look, with their ids.
fn asked(phone: &Phone) -> Vec<(u64, Request)> {
    let all = std::iter::from_fn(|| phone.requests.try_recv().ok());
    let its = |(_, r): &(u64, Request)| {
        matches!(
            r,
            Request::GetWidgets { .. } | Request::SetWidget { .. } | Request::PressWidget { .. }
        )
    };
    all.filter(its).collect()
}

fn wire(id: &str, rev: u64, about: Value, content: &str) -> Wire {
    Wire {
        id: id.into(),
        rev,
        scope: of_thread(&tid("a")),
        place: "chat.side".into(),
        about: about.to_string(),
        content: content.into(),
    }
}

fn plan(rev: u64, done: usize, folded: bool) -> Wire {
    let state = |i| match i {
        i if i < done => "done",
        i if i == done => "working",
        _ => "none",
    };
    let rows: Vec<_> = (0..5)
        .map(|i| json!({"title": format!("Step {i}"), "state": state(i)}))
        .collect();
    let content = json!({"schema": 1, "title": {"text": "Plan"}, "icon": "list-checks",
        "fact": format!("{done} of 5"), "fact_always": true, "now": format!("Step {done}"),
        "finished": done == 5, "parts": [{"part": "steps", "rows": rows}]});
    let about = json!({"maker": {"kind": "bunshn"}, "source": "plan", "order": 1,
        "folded": {"computer": false, "phone": folded}});
    wire("w1", rev, about, &content.to_string())
}

fn of_agent(id: &str, content: &str) -> Wire {
    let about = json!({"maker": {"kind": "agent", "name": "Claude"}, "order": 2});
    wire(id, 1, about, content)
}

/// Answers the ask that is under way.
fn give(phone: &Phone, list: Vec<Wire>) {
    let asked = asked(phone);
    let [(id, Request::GetWidgets { .. })] = &asked[..] else {
        panic!("{asked:?}")
    };
    let all = Answer {
        list,
        gone: vec![],
        more: false,
    };
    phone.hear(NetMsg::Response(*id, Ok(Response::Widgets(all))));
}

fn shows(phone: &Phone) {
    let ev = EphemeralEvent::ShowsWidgets { schema: 1 };
    phone.hear(NetMsg::Ephemeral(ev));
}

/// The thread "a" on the screen, with a plan of two steps, one done.
fn phone() -> Phone {
    let phone = Phone::new(vec![]);
    phone.core.open("a".into());
    let entry = |content: &str, status| PlanEntry {
        content: content.into(),
        status,
    };
    let event = Event::PlanUpdated {
        thread_id: tid("a"),
        entries: vec![
            entry("Old one", PlanStatus::Completed),
            entry("Old two", PlanStatus::InProgress),
        ],
    };
    phone.hear(NetMsg::Event(event));
    phone
}

#[test]
fn a_computer_without_widgets_has_its_plan_as_before() {
    let phone = phone();
    assert!(asked(&phone).is_empty(), "it does not know the question");
    let plan = phone.chat().plan.unwrap();
    assert_eq!((&*plan.fact, &*plan.now), ("1 of 2", "Old two"));
    assert!(!plan.open && plan.lines.is_empty());
    phone.core.fold_widget(String::new(), false);
    let plan = phone.chat().plan.unwrap();
    let states: Vec<_> = plan.lines.iter().map(|l| l.state).collect();
    assert_eq!(states, [WidgetMark::Done, WidgetMark::Current]);
    assert!(asked(&phone).is_empty() && phone.core.widgets().is_empty());
}

#[test]
fn plan_is_over_the_box_and_goes_when_it_is_done() {
    let phone = phone();
    shows(&phone);
    give(&phone, vec![plan(3, 1, true)]);
    let now = phone.chat().plan.unwrap();
    assert_eq!((&*now.fact, &*now.now), ("1 of 5", "Step 1"));
    assert!(now.lines.is_empty() && now.by.is_empty());
    assert!(phone.core.widgets().is_empty(), "nowhere twice");
    // Open at once, and the computer hears of it.
    phone.core.fold_widget("w1".into(), false);
    let now = phone.chat().plan.unwrap();
    assert_eq!(now.lines.len(), 5);
    assert_eq!(now.lines[1].state, WidgetMark::Current, "one thing turns");
    let set = asked(&phone);
    let [(id, Request::SetWidget { change, .. })] = &set[..] else {
        panic!("{set:?}")
    };
    let change: Value = serde_json::from_str(change).unwrap();
    assert_eq!(change, json!({"fold": false, "on": "phone"}));
    // Refused, it is as it was.
    let no = ProtoError {
        code: ErrorCode::Internal,
        message: "no".into(),
    };
    phone.hear(NetMsg::Response(*id, Err(no)));
    assert!(!phone.chat().plan.unwrap().open);
    assert_eq!(phone.chat().error, "no");
    // Without the computer the last one stays.
    phone.hear(NetMsg::Offline(Link::Connecting));
    assert_eq!(phone.chat().plan.unwrap().fact, "1 of 5");
    phone.hear(NetMsg::Online(None, vec![]));
    shows(&phone);
    give(&phone, vec![plan(9, 5, true)]);
    assert_eq!(phone.chat().plan, None);
}

#[test]
fn a_later_content_shows_its_words_and_presses_only_what_is_known() {
    let later = include_str!("../../../../crates/bunshn-client/tests/widgets/later.json");
    let newer = include_str!("../../../../crates/bunshn-client/tests/widgets/schema-2.json");
    let phone = phone();
    shows(&phone);
    give(&phone, vec![of_agent("w2", later), of_agent("w3", newer)]);
    let all = phone.core.widgets();
    assert_eq!(all[0].by, "made by Claude");
    let can: Vec<_> = all[0]
        .lines
        .iter()
        .filter_map(|l| l.press.as_ref())
        .collect();
    let can: Vec<_> = can.iter().map(|p| &*p.part).collect();
    assert_eq!(can, ["w", "notes"]);
    assert_eq!(all[0].lines[0].title, "62% of the upload");
    let update = |l: &&WidgetLine| l.kind == LineIs::Update && l.title == form::UPDATE;
    assert!(all[0].lines.iter().any(|l| update(&l)));
    assert!(all[1].press.is_none());
    assert!(all[1].lines.iter().all(|l| l.press.is_none()));
    assert_eq!(all[1].lines[0].title, "Linux (done)");
}

#[test]
fn nothing_is_told_while_the_app_is_away() {
    let phone = phone();
    shows(&phone);
    give(&phone, vec![plan(3, 1, true)]);
    phone.core.shown(false);
    let end = asked(&phone);
    assert!(
        matches!(&end[..], [(_, Request::GetWidgets { scopes, .. })] if scopes.is_empty()),
        "{end:?}"
    );
    phone.core.shown(true);
    give(&phone, vec![plan(4, 2, true)]);
    assert_eq!(phone.chat().plan.unwrap().fact, "2 of 5");
}

#[test]
fn a_press_writes_a_message_or_asks_first() {
    let phone = phone();
    let press = |answer: WidgetPressed| {
        let (core, requests) = (&phone.core, &phone.requests);
        let press = core.press_widget("a".into(), "w2".into(), "b".into(), 7, None);
        let answers = async {
            loop {
                let (id, req) = requests.recv().await.unwrap();
                if let Request::PressWidget { act, thread, .. } = req {
                    assert_eq!((act, thread), (7, Some(tid("a"))));
                    break id;
                }
            }
        };
        smol::block_on(async {
            let mut press = std::pin::pin!(press);
            let id = smol::future::or(answers, async {
                let _ = press.as_mut().await;
                panic!("no answer yet")
            })
            .await;
            phone.hear(NetMsg::Response(id, Ok(Response::WidgetPressed(answer))));
            press.await
        })
    };
    let put = WidgetPressed::Put {
        text: "From the widget: Look".into(),
        files: vec![],
    };
    assert_eq!(press(put).unwrap(), WidgetDid::Written);
    assert_eq!(phone.core.text(), "From the widget: Look");
    let ask = WidgetPressed::Ask {
        text: "https://example.com".into(),
        confirm: "c".into(),
    };
    assert!(matches!(press(ask).unwrap(), WidgetDid::Ask { .. }));
    let open = |target: &str| WidgetPressed::Open {
        target: target.into(),
    };
    let file = press(open(r#"{"file":"a.md","line":3}"#)).unwrap();
    let spot = Spot::File {
        path: "a.md".into(),
        line: Some(3),
    };
    assert_eq!(file, WidgetDid::Place { spot });
    assert!(press(open(r#"{"tool":"files"}"#)).is_err());
    assert!(press(open(r#"{"planet":"x"}"#)).is_err());
}

/// Presses, and answers the requests that it leads to, in turn.
fn press(
    phone: &Phone,
    (part, act): (&str, u64),
    yes: Option<&str>,
    answers: Vec<Response>,
) -> (Result<WidgetDid, CoreError>, Vec<Request>) {
    let core = &phone.core;
    let yes = yes.map(str::to_owned);
    let press = core.press_widget("a".into(), "w3".into(), part.into(), act, yes);
    let mut seen = vec![];
    let answering = async {
        for answer in answers {
            let (id, req) = loop {
                let (id, req) = phone.requests.recv().await.unwrap();
                if matches!(
                    req,
                    Request::PressWidget { .. } | Request::GetCheckLog { .. }
                ) {
                    break (id, req);
                }
            };
            seen.push(req);
            phone.hear(NetMsg::Response(id, Ok(answer)));
        }
        std::future::pending().await
    };
    let did = smol::block_on(smol::future::or(press, answering));
    (did, seen)
}

fn sent(req: &Request) -> (Value, Option<&str>) {
    let Request::PressWidget {
        values, confirm, ..
    } = req
    else {
        panic!("{req:?}")
    };
    (serde_json::from_str(values).unwrap(), confirm.as_deref())
}

#[test]
fn a_pull_request_is_merged_as_it_was_asked() {
    let content = json!({"schema": 1, "title": {"text": "Retry #7"}, "parts": [
        {"part": "choice", "id": "how", "label": "How to merge", "value": "Squash", "options": [
            {"value": "Squash", "label": "Squash and merge"},
            {"value": "Merge", "label": "Merge commit"}]},
        {"part": "switch", "id": "branch", "label": "Then delete the branch", "value": true},
        {"part": "button", "id": "next", "label": "Merge", "act": 5, "takes": ["how", "branch"],
            "must": ["takes"], "do": {"action": "command", "name": "merge", "must": ["name"]}},
        {"part": "button", "id": "web", "label": "Look", "act": 6,
            "do": {"action": "open", "web": "https://example.com"}}]});
    let about = json!({"maker": {"kind": "bunshn"}, "source": "pull-request", "order": 1,
        "folded": {"computer": false, "phone": false}});
    let phone = phone();
    shows(&phone);
    give(&phone, vec![wire("w3", 1, about, &content.to_string())]);
    let pick = |part: &str, value: &str| {
        let core = &phone.core;
        core.pick_widget("w3".into(), part.into(), value.into());
    };
    pick("branch", "false");
    // Not one of its options.
    pick("how", "Rebase");
    let lines = phone.core.widgets().remove(0).lines;
    assert_eq!((&*lines[0].value, lines[0].options.len()), ("Squash", 2));
    assert_eq!((lines[1].kind, &*lines[1].value), (LineIs::Switch, "false"));
    let asks: Vec<_> = lines.iter().filter_map(|l| l.press.as_ref()).collect();
    let asks: Vec<_> = asks.iter().map(|p| &*p.asks).collect();
    assert_eq!(asks, ["Merge", "Open"]);

    let pressed = |did| vec![Response::WidgetPressed(did)];
    let ask = || WidgetPressed::Ask {
        text: "Merge #7 into main?".into(),
        confirm: "c".into(),
    };
    let first = json!({"how": "Squash", "branch": false});
    let (did, reqs) = press(&phone, ("next", 5), None, pressed(ask()));
    assert!(matches!(did.unwrap(), WidgetDid::Ask { .. }));
    assert_eq!(sent(&reqs[0]), (first.clone(), None));
    // What is picked while it asks is not what the user says yes to.
    pick("how", "Merge");
    let (did, reqs) = press(&phone, ("next", 5), Some("c"), pressed(WidgetPressed::Done));
    assert_eq!(did.unwrap(), WidgetDid::Done);
    assert_eq!(sent(&reqs[0]), (first, Some("c")));

    let way = |label: &str, confirm: &str| bunshn_protocol::WidgetWay {
        label: label.into(),
        confirm: confirm.into(),
    };
    let ways = vec![way("Stash and update", "s"), way("Commit\u{2026}", "t")];
    let choose = WidgetPressed::Choose {
        text: "1 changed file is in the way".into(),
        ways,
    };
    let (did, _) = press(&phone, ("next", 5), None, pressed(choose));
    let WidgetDid::Choose { ways, .. } = did.unwrap() else {
        panic!("a choice")
    };
    assert_eq!((ways.len(), &*ways[1].confirm), (2, "t"));
    let open = |target: &str| {
        Response::WidgetPressed(WidgetPressed::Open {
            target: target.into(),
        })
    };
    let commit = vec![open(r#"{"tool":"commit","then":"update"}"#)];
    let (did, reqs) = press(&phone, ("next", 5), Some("t"), commit);
    assert_eq!(did.unwrap(), WidgetDid::Commit);
    assert_eq!(sent(&reqs[0]).0["how"], "Merge");

    // A log, or the page of the check.
    let to = r#"{"log":"11","name":"unit","page":"https://example.com/11"}"#;
    let end = Response::CheckLog(Some("FAIL retry".into()));
    let (did, reqs) = press(&phone, ("web", 6), None, vec![open(to), end]);
    let log = WidgetDid::Log {
        name: "unit".into(),
        text: "FAIL retry".into(),
    };
    assert_eq!(did.unwrap(), log);
    assert!(matches!(&reqs[1], Request::GetCheckLog { log, .. } if log == "11"));
    let none = vec![open(to), Response::CheckLog(None)];
    let (did, _) = press(&phone, ("web", 6), None, none);
    assert!(matches!(did.unwrap(), WidgetDid::Web { .. }));
    let settings = vec![open(r#"{"tool":"git-settings"}"#)];
    assert!(press(&phone, ("web", 6), None, settings).0.is_err());
}

fn side(id: &str, rev: u64, source: &str, content: &Value) -> Wire {
    let about = json!({"maker": {"kind": "bunshn"}, "source": source, "order": 1,
        "folded": {"computer": false, "phone": false}});
    wire(id, rev, about, &content.to_string())
}

#[test]
fn a_bar_and_columns_are_drawn() {
    let phone = phone();
    shows(&phone);
    let until = now_ms() + 3 * 3_600_000 + 30_000;
    let content = json!({"schema": 1, "title": {"text": "Usage"}, "parts": [
        {"part": "progress", "title": "Week", "value": 26, "note": "26%", "mark": 50,
            "state": "warning", "until": until},
        {"part": "columns", "title": "Cost of each turn", "from": "Turn 1", "to": "Turn 2",
            "rows": [{"title": "$1", "value": 1}, {"title": "$4", "value": 4, "state": "failed"}]}]});
    give(&phone, vec![side("w3", 1, "usage", &content)]);
    let lines = phone.core.widgets().remove(0).lines;
    let (bar, columns) = (&lines[0], &lines[1]);
    assert_eq!(
        (bar.kind, bar.share, bar.mark),
        (LineIs::Progress, 0.26, Some(0.5))
    );
    assert_eq!(
        (&*bar.note, bar.state),
        ("26% \u{b7} in 3h", WidgetMark::Warning)
    );
    assert_eq!(
        (columns.kind, &*columns.note, &*columns.value),
        (LineIs::Columns, "Turn 1", "Turn 2")
    );
    let bars: Vec<_> = columns
        .bars
        .iter()
        .map(|b| (&*b.title, b.share, b.state))
        .collect();
    assert_eq!(
        bars,
        [
            ("$1", 0.25, WidgetMark::Nothing),
            ("$4", 1., WidgetMark::Failed)
        ]
    );
}

#[test]
fn a_switch_with_a_do_is_pressed_at_once() {
    let content = |value: bool| {
        json!({"schema": 1, "title": {"text": "Retry"}, "parts": [
            {"part": "switch", "id": "s", "label": "Auto-merge", "value": value, "act": 9,
                "must": ["do"], "do": {"action": "command", "name": "auto", "must": ["name"]}}]})
    };
    let phone = phone();
    shows(&phone);
    give(&phone, vec![side("w3", 1, "pull-request", &content(false))]);
    let line = || phone.core.widgets().remove(0).lines.remove(0);
    assert_eq!(line().press.map(|p| (p.act, p.part)), Some((9, "s".into())));
    let turn = || {
        phone
            .core
            .pick_widget("w3".into(), "s".into(), "true".into())
    };
    // Refused, it is as the content has it.
    turn();
    let no = ProtoError {
        code: ErrorCode::Internal,
        message: "no".into(),
    };
    let core = &phone.core;
    let failing = core.press_widget("a".into(), "w3".into(), "s".into(), 9, None);
    let answering = async {
        let (id, req) = loop {
            let (id, req) = phone.requests.recv().await.unwrap();
            if matches!(req, Request::PressWidget { .. }) {
                break (id, req);
            }
        };
        assert_eq!(sent(&req).0, json!({"s": true}));
        assert_eq!(line().value, "true", "while it is under way");
        phone.hear(NetMsg::Response(id, Err(no)));
        std::future::pending().await
    };
    assert!(smol::block_on(smol::future::or(failing, answering)).is_err());
    assert_eq!(line().value, "false");
    // Done, it stays until the computer says how it is now.
    turn();
    let done = vec![Response::WidgetPressed(WidgetPressed::Done)];
    let (did, reqs) = press(&phone, ("s", 9), None, done);
    assert_eq!(did.unwrap(), WidgetDid::Done);
    assert_eq!(sent(&reqs[0]).0, json!({"s": true}));
    assert_eq!(line().value, "true");
    let ev = EphemeralEvent::WidgetChanged {
        scope: of_thread(&tid("a")),
        id: "w3".into(),
        rev: 2,
    };
    phone.hear(NetMsg::Ephemeral(ev));
    give(&phone, vec![side("w3", 2, "pull-request", &content(false))]);
    assert_eq!(line().value, "false");
}

#[test]
fn what_a_press_opens_is_a_screen_of_the_phone_or_is_said() {
    let phone = phone();
    let open = |target: &str| {
        let opened = Response::WidgetPressed(WidgetPressed::Open {
            target: target.into(),
        });
        press(&phone, ("b", 1), None, vec![opened]).0
    };
    let place = |spot| WidgetDid::Place { spot };
    let turn = Spot::Change {
        turn_id: "t9".into(),
        title: "Changes".into(),
        path: None,
    };
    assert_eq!(open(r#"{"turn":"t9"}"#).unwrap(), place(turn));
    assert_eq!(
        open(r#"{"run":"7"}"#).unwrap(),
        place(Spot::Command { run: 7 })
    );
    let helper = WidgetDid::Helper {
        id: "c1".into(),
        opens: false,
    };
    assert_eq!(open(r#"{"helper":"c1"}"#).unwrap(), helper);
    let project = {
        let me = crate::lock(&phone.core.inner);
        me.state.thread(&tid("a")).unwrap().project_id.0.clone()
    };
    let memory = |note| WidgetDid::Memory {
        project: project.clone(),
        note,
    };
    assert_eq!(open(r#"{"note":"4"}"#).unwrap(), memory(Some(4)));
    assert_eq!(open(r#"{"tool":"memory"}"#).unwrap(), memory(None));
    assert_eq!(
        open(r#"{"tool":"automations"}"#).unwrap(),
        WidgetDid::Automations
    );
    let said = |target: &str| open(target).unwrap_err().to_string();
    assert!(said(r#"{"tool":"limits"}"#).contains("on your computer only"));
    assert!(said(r#"{"stash":"abc"}"#).contains("on your computer only"));
}

#[test]
fn the_widget_of_the_work_says_that_it_is() {
    let phone = phone();
    shows(&phone);
    let content = json!({"schema": 1, "title": {"text": "Threads"},
        "parts": [{"part": "text", "text": "Nothing"}]});
    let named = of_agent("w5", &content.to_string());
    give(&phone, vec![side("w4", 1, "threads", &content), named]);
    let work: Vec<bool> = phone.core.widgets().iter().map(|w| w.work).collect();
    assert_eq!(work, [true, false]);
}
