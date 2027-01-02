//! How a sub-thread's panel shows its chat: by the same settings as the main chat.

use std::time::Instant;

use bunshn_protocol::{ApprovalId, Event, MessageTo, Role, ThreadStatus, TurnId, Unsent};
use gpui_kit::{Entity, Modifiers, TestAppContext, VisualTestContext, point, px};

use super::{draw, hear, key, rig, text, tid};
use crate::BunshnApp;
use crate::net::NetEvent;
use crate::settings::ChatDetail;
use crate::timeline::{Row, TimelineState, TlRow};

fn message_to(to: MessageTo, text: &str) -> Unsent {
    Unsent {
        to,
        text: text.into(),
        files: Vec::new(),
        setup: None,
    }
}

fn says(role: Role, text: &str) -> Event {
    Event::MessageAppended {
        thread_id: tid(2),
        role,
        text: text.into(),
        message_id: None,
    }
}

/// A step that begins, and its end if it has one.
fn step(call: &str, name: &str, input: &str, ok: Option<bool>) -> Vec<Event> {
    let mut out = vec![Event::ToolCallStarted {
        thread_id: tid(2),
        call_id: call.into(),
        name: name.into(),
        input_summary: String::new(),
        input_json: input.into(),
    }];
    out.extend(ok.map(|ok| Event::ToolCallFinished {
        thread_id: tid(2),
        call_id: call.into(),
        ok,
        output_excerpt: "Process exited with code 101".into(),
    }));
    out
}

fn chat(events: impl IntoIterator<Item = Event>) -> TimelineState {
    let mut tl = TimelineState::default();
    events.into_iter().for_each(|e| tl.apply(e));
    tl
}

/// The sub-thread "t2" has this chat.
fn give(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, tl: TimelineState) {
    app.update(cx, |app, cx| {
        app.kids.brief.remove(&tid(2));
        app.kids.tl.insert(tid(2), tl);
        app.sync_kid_list();
        cx.notify();
    });
    draw(cx);
}

fn set(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, detail: ChatDetail) {
    app.update(cx, |app, cx| {
        app.settings.chat_detail = detail;
        cx.notify();
    });
    draw(cx);
}

fn rows(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> usize {
    app.read_with(cx, |app, _| {
        app.kids.panes.of(&tid(2)).unwrap().list.item_count()
    })
}

fn ends(ok: bool, error: Option<&str>) -> Event {
    Event::TurnCompleted {
        thread_id: tid(2),
        turn_id: TurnId("u".into()),
        ok,
        error: error.map(Into::into),
        usage: None,
    }
}

/// A turn that is over, with a step that failed, and one that went on after words.
fn turns() -> Vec<Event> {
    let run = r#"{"command":"cargo test"}"#;
    let mut all = vec![says(Role::User, "go"), says(Role::Assistant, "First")];
    all.extend(step("a", "Bash", run, Some(true)));
    all.extend(step("b", "Bash", run, Some(false)));
    all.push(says(Role::Assistant, "Then"));
    all.extend(step("c", "Bash", run, Some(true)));
    all.push(says(Role::Assistant, "Done"));
    all.push(ends(true, None));
    all
}

fn stands(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, status: ThreadStatus) {
    app.update(cx, |app, cx| {
        app.threads.iter_mut().for_each(|t| t.status = status);
        cx.notify();
    });
    draw(cx);
}

/// The rows without the keys of their messages, which are no two alike, and without what is the
/// main chat's alone: the Settle button and the line of its sub-thread. Its working line is above
/// the message box, a panel's the last row.
fn shapes(rows: &[TlRow]) -> Vec<String> {
    let all = rows
        .iter()
        .filter(|r| !matches!(r.row, Row::Settle | Row::Subs(..) | Row::Working));
    let shape = |r: &TlRow| match r.row {
        Row::User(a, n) => format!("user {} {n}", a.ix),
        Row::Item(a) => format!("item {}", a.ix),
        Row::Step(a) => format!("step {}", a.ix),
        Row::Line(a, n, open) => format!("line {} {n} {open}", a.ix),
        Row::Turn(a, open) => format!("turn {} {open}", a.ix),
        row => format!("{row:?}"),
    };
    all.map(shape).collect()
}

#[gpui_kit::test]
fn a_panel_has_the_rows_of_the_main_chat(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 1, 800.);
    let run = r#"{"command":"make"}"#;
    let over = || turns()[..turns().len() - 1].to_vec();
    let with = |more: Vec<Event>| [over(), more].concat();
    let next = vec![says(Role::User, "more"), says(Role::Assistant, "Now")];
    let goes = [
        next,
        step("d", "Bash", run, Some(false)),
        step("e", "Bash", run, None),
    ];
    let (idle, working) = (ThreadStatus::Idle, ThreadStatus::Working);
    let chats = [
        ("over", turns(), idle),
        ("failed", with(vec![ends(false, Some("it is gone"))]), idle),
        (
            "stopped",
            with(vec![ends(false, Some("interrupted"))]),
            idle,
        ),
        ("at work", [turns(), goes.concat()].concat(), working),
    ];
    let mut seen = Vec::new();
    for (name, events, status) in chats {
        app.update(cx, |app, _| {
            app.loading = false;
            app.tl = chat(events.clone());
        });
        give(&app, cx, chat(events));
        stands(&app, cx, status);
        for detail in ChatDetail::ALL {
            set(&app, cx, detail);
            let (main, panel) = app.read_with(cx, |app, _| {
                let panel = &app.kids.panes.of(&tid(2)).unwrap().rows;
                (shapes(&app.tl_rows), shapes(panel))
            });
            assert_eq!(panel, main, "{name}, {detail:?}");
            seen.push(panel.len());
        }
    }
    // All of it under the head, and the prompt, the head and the answer.
    assert_eq!(seen[..3], [10, 3, 3]);
}

#[gpui_kit::test]
fn what_needs_the_user_shows_whatever_is_chosen(cx: &mut TestAppContext) {
    let (app, asked, cx) = rig(cx, 1, 800.);
    set(&app, cx, ChatDetail::Minimal);
    let asks = Event::ApprovalRequested {
        thread_id: tid(2),
        approval_id: ApprovalId("ask".into()),
        tool_name: "Bash".into(),
        input_summary: "make".into(),
        input_json: r#"{"command":"make"}"#.into(),
        call_id: None,
    };
    let mut events = vec![says(Role::User, "go"), says(Role::Assistant, "May I?")];
    events.push(asks);
    give(&app, cx, chat(events));
    stands(&app, cx, ThreadStatus::NeedsYou);
    assert!(cx.debug_bounds("request").is_some());

    let mut failed = turns();
    failed.pop();
    failed.push(ends(false, Some("the harness is gone")));
    give(&app, cx, chat(failed));
    stands(&app, cx, ThreadStatus::Idle);
    assert!(cx.debug_bounds("error-card").is_some());
    let again = cx.debug_bounds("try-again").expect("its button");
    while asked.try_recv().is_ok() {}
    cx.simulate_click(again.center(), Modifiers::none());
    draw(cx);
    let sent = std::iter::from_fn(|| asked.try_recv().ok());
    let sent: Vec<String> = sent.map(|c| format!("{:?}", c.req)).collect();
    assert!(
        sent.iter().any(|r| r.contains("t2")) && !sent.iter().any(|r| r.contains("t1")),
        "of its own thread: {sent:?}"
    );
}

/// Its chat opens by a click on the line over the turn, and stays so.
#[gpui_kit::test]
fn a_fold_stays_open_while_the_thread_goes_on(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 1, 800.);
    set(&app, cx, ChatDetail::Minimal);
    give(&app, cx, chat(turns()));
    stands(&app, cx, ThreadStatus::Idle);
    assert_eq!(rows(&app, cx), 3);
    let head = app.read_with(cx, |app, _| {
        let list = &app.kids.panes.of(&tid(2)).unwrap().list;
        list.bounds_for_item(1).expect("the head")
    });
    let on = point(head.left() + px(30.), head.bottom() - px(10.));
    cx.simulate_click(on, Modifiers::none());
    draw(cx);
    let open = rows(&app, cx);
    assert!(open > 3);
    hear(&app, cx, NetEvent::Event(says(Role::User, "more")));
    hear(&app, cx, NetEvent::Event(says(Role::Assistant, "Yes")));
    hear(&app, cx, text(2));
    draw(cx);
    assert_eq!(rows(&app, cx), open + 3);
}

#[gpui_kit::test]
fn a_covered_tab_with_an_unsent_message_has_a_pencil(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    app.update_in(cx, |app, window, cx| {
        for n in [2, 3] {
            let to = MessageTo::Thread(tid(n));
            app.restore(message_to(to, "later"), window, cx);
        }
        app.pick_pane(&key(3), window, cx);
    });
    draw(cx);
    let has = |cx: &mut VisualTestContext, n: i64| {
        let name = app.read_with(cx, |_, _| key(n).name());
        let id: &'static str = Box::leak(format!("unsent-{name}").into_boxed_str());
        cx.debug_bounds(id).is_some()
    };
    // The box of the one in front shows its message.
    assert!(has(cx, 2) && !has(cx, 3));
    app.update_in(cx, |app, window, cx| app.pick_pane(&key(2), window, cx));
    draw(cx);
    assert!(has(cx, 3) && !has(cx, 2));
}

/// `cargo test --release -p bunshn-desktop draw_time_of_a_long_sub -- --ignored --nocapture`
#[gpui_kit::test]
#[ignore = "measures"]
fn draw_time_of_a_long_sub_thread(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 1, 800.);
    let words = "The change is in and its tests pass; nothing else had to move for it. ";
    let mut events = Vec::new();
    for turn in 0..40 {
        events.push(says(Role::User, "Go on"));
        for part in 0..5 {
            events.push(says(Role::Assistant, &words.repeat(3)));
            for n in 0..6 {
                let input = r#"{"command":"cargo test"}"#;
                let call = format!("{turn}-{part}-{n}");
                events.extend(step(&call, "Bash", input, Some(n != 3)));
            }
        }
        events.push(says(Role::Assistant, &words.repeat(8)));
    }
    give(&app, cx, chat(events));
    for detail in ChatDetail::ALL {
        app.update(cx, |app, cx| {
            app.settings.chat_detail = detail;
            cx.notify();
        });
        draw(cx);
        let mut all: Vec<f64> = (0..200)
            .map(|_| {
                app.update(cx, |_, cx| cx.notify());
                cx.update(|window, cx| {
                    let start = Instant::now();
                    window.draw(cx).clear(cx);
                    start.elapsed().as_secs_f64() * 1000.
                })
            })
            .collect();
        all.sort_by(f64::total_cmp);
        let rows = app.read_with(cx, |app, _| app.kids.panes.open[0].list.item_count());
        eprintln!("{detail:?}: {rows} rows, a frame {:.2} ms", all[100]);
    }
}
