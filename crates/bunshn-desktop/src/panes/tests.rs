use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use bunshn_protocol::{
    ApprovalId, EphemeralEvent, Event, Thread, ThreadId, ThreadOrigin, ThreadStatus,
};
use gpui_kit::component::dock::{InsertTarget, PanelId};
use gpui_kit::{Entity, Focusable as _, TestAppContext, VisualTestContext, px, size};

use super::{Key, Node};
use crate::BunshnApp;
use crate::drawn::{main_window, project, working};
use crate::net::{Cmd, NetEvent};
use crate::place::Spot;
use crate::settings::PanelTab;
use bunshn_client::layout::Edge;

thread_local! {
    /// How often each panel was drawn.
    static DRAWN: RefCell<HashMap<Key, usize>> = RefCell::default();
}

pub(super) fn drawn(key: &Key) {
    DRAWN.with_borrow_mut(|d| *d.entry(key.clone()).or_default() += 1);
}

fn draws() -> usize {
    DRAWN.with_borrow(|d| d.values().sum())
}

fn tid(n: i64) -> ThreadId {
    ThreadId(format!("t{n}"))
}

fn key(n: i64) -> Key {
    Key::Thread(tid(n))
}

fn kid(n: i64) -> Thread {
    let mut t = working(n);
    t.parent_id = Some(tid(1));
    t.origin = Some(ThreadOrigin::Agent);
    t.created_at = n;
    t
}

/// The open chat "t1" with `n` sub-threads at work, and its Threads tab beside it in a room of
/// about `width`.
fn rig(
    cx: &mut TestAppContext,
    n: i64,
    width: f32,
) -> (
    Entity<BunshnApp>,
    async_channel::Receiver<Cmd>,
    &mut VisualTestContext,
) {
    let (app, cx) = main_window(cx);
    cx.update(|window, _| window.activate_window());
    cx.simulate_resize(size(px(1800.), px(980.)));
    let (cmds, asked) = async_channel::unbounded();
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.envs[0].cmds = cmds;
        app.envs[0].status = crate::net::Status::Connected;
        app.put_project(env, project("p", "t1"));
        app.threads = std::iter::once(working(1))
            .chain((2..2 + n).map(kid))
            .collect::<Vec<_>>()
            .into();
        app.settings.sidebar_open = false;
        widen(app, width);
        app.select(tid(1), window, cx);
        app.set_panel_tab(PanelTab::Thread, window, cx);
    });
    draw(cx);
    (app, asked, cx)
}

/// The tool panel at this width, as if the app had started with it.
fn widen(app: &mut BunshnApp, width: f32) {
    app.settings.panel_width = width;
    app.shells.clear();
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.run_until_parked();
}

fn hear(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, ev: NetEvent) {
    app.update_in(cx, |app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.apply(env, ev, window, cx);
    });
    cx.run_until_parked();
}

fn open(app: &BunshnApp) -> Vec<Key> {
    app.kids.panes.open.iter().map(|p| p.key.clone()).collect()
}

fn text(n: i64) -> NetEvent {
    NetEvent::Ephemeral(EphemeralEvent::TextDelta {
        thread_id: tid(n),
        message_id: "m".into(),
        text: "word ".into(),
    })
}

#[gpui_kit::test]
fn a_chat_opens_its_working_threads_and_a_new_one_by_itself(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    app.update(cx, |app, _| assert_eq!(open(app), [key(2), key(3)]));
    app.update_in(cx, |app, window, cx| {
        app.set_panel_tab(PanelTab::Diff, window, cx);
        app.input.update(cx, |i, cx| i.focus(window, cx));
    });
    draw(cx);
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(4))));
    // One further down and a fork are opened with a click.
    let mut nested = kid(5);
    nested.parent_id = Some(tid(2));
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(nested)));
    let mut fork = kid(6);
    fork.origin = Some(ThreadOrigin::Fork);
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(fork)));
    draw(cx);
    app.update_in(cx, |app, window, cx| {
        assert_eq!(open(app), [key(2), key(3), key(4)]);
        // Neither the tab nor the keyboard moved; a dot says that it is there.
        assert!(app.settings.places.on_show(PanelTab::Diff));
        assert!(app.has_dot(PanelTab::Thread));
        assert!(app.input.focus_handle(cx).is_focused(window));
    });
    // A hidden dock stays hidden.
    app.update(cx, |app, _| app.hide_panel());
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(7))));
    app.update(cx, |app, _| {
        assert!(!app.settings.places.dock_open());
        assert!(app.kids.panes.has(&tid(7)));
    });
}

#[gpui_kit::test]
fn a_closed_panel_stays_closed_and_the_others_share_its_room(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 800.);
    app.update_in(cx, |app, window, cx| app.close_pane(&key(3), window, cx));
    draw(cx);
    let mut again = kid(3);
    again.updated_at = 9;
    hear(&app, cx, NetEvent::Event(Event::ThreadUpdated(again)));
    draw(cx);
    app.update(cx, |app, _| {
        assert_eq!(open(app), [key(2), key(4)]);
        assert_eq!(
            app.kids.panes.tree.as_ref().unwrap().panes(),
            [key(2), key(4)]
        );
    });
    // Another chat and back.
    app.update_in(cx, |app, window, cx| {
        app.threads.push(working(20));
        app.select(tid(20), window, cx);
    });
    draw(cx);
    app.update(cx, |app, _| assert!(open(app).is_empty()));
    app.update_in(cx, |app, window, cx| app.select(tid(1), window, cx));
    draw(cx);
    app.update(cx, |app, _| assert_eq!(open(app), [key(2), key(4)]));
}

/// The user drags the panel of `moved` onto that of `onto`, as a tab of it.
fn drag_to_tab(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, moved: Key, onto: Key) {
    app.update_in(cx, |app, window, cx| {
        let node = app.group_of(&onto, cx).unwrap();
        let view = app.kids.panes.get(&moved).unwrap().view.entity_id();
        let dock = app.kids.panes.dock.clone().unwrap();
        dock.update(cx, |area, cx| {
            let target = InsertTarget::Tabs {
                node,
                ix: None,
                activate: true,
            };
            area.move_panel(PanelId::from(view), target, window, cx);
        });
    });
    draw(cx);
}

fn tree(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Node<Key> {
    app.update(cx, |app, _| app.kids.panes.tree.clone().unwrap())
}

#[gpui_kit::test]
fn what_the_user_arranged_is_not_regridded_and_survives_a_restart(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 800.);
    drag_to_tab(&app, cx, key(4), key(2));
    let mine = tree(&app, cx);
    assert_eq!(mine.groups().len(), 2);
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(5))));
    draw(cx);
    // 2 and 4 are still together: the new one halved the largest group.
    let now = tree(&app, cx);
    assert!(now.groups().iter().any(|(p, _)| *p == [key(2), key(4)]));
    assert_eq!(now.groups().len(), 3);

    // The next start, with the same settings: one thread is gone by then.
    app.update_in(cx, |app, window, cx| {
        let kept = serde_json::to_string(&app.settings.thread_panels).unwrap();
        app.settings.thread_panels = serde_json::from_str(&kept).unwrap();
        app.kids.panes = Default::default();
        app.threads.retain(|t| t.id != tid(3));
        app.ensure_panes(window, cx);
    });
    draw(cx);
    let back = tree(&app, cx);
    assert!(back.groups().iter().any(|(p, _)| *p == [key(2), key(4)]));
    assert_eq!(back.panes().len(), 3);

    app.update_in(cx, |app, window, cx| app.tidy_panes(window, cx));
    draw(cx);
    assert_eq!(tree(&app, cx).groups().len(), 3, "each on its own again");
}

#[gpui_kit::test]
fn a_room_too_small_for_the_arrangement_shows_the_panel_used_last(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 900.);
    // Side by side needs 720.
    app.update_in(cx, |app, window, cx| {
        app.kids.panes.arranged = true;
        let tree = Node::Split {
            across: true,
            parts: vec![(None, Node::one(key(2))), (None, Node::one(key(3)))],
        };
        app.set_tree(Some(tree), window, cx);
        app.kids.panes.last = Some(key(3));
    });
    draw(cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx).len(), 2));
    app.update(cx, |app, cx| {
        widen(app, 400.);
        cx.notify();
    });
    draw(cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx), [key(3)]));
    app.update(cx, |app, cx| {
        widen(app, 900.);
        cx.notify();
    });
    draw(cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx).len(), 2));
}

#[gpui_kit::test]
fn the_keys_step_through_enlarge_and_close_panels(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    let at = |app: &Entity<BunshnApp>, cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| app.keyboard_pane(window, cx))
    };
    app.update_in(cx, |app, window, cx| {
        app.input.update(cx, |i, cx| i.focus(window, cx));
    });
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    assert_eq!(at(&app, cx), Some(key(2)));
    cx.simulate_keystrokes("f6");
    draw(cx);
    assert_eq!(at(&app, cx), Some(key(3)));
    cx.simulate_keystrokes("shift-escape");
    draw(cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx), [key(3)]));
    cx.simulate_keystrokes("shift-escape");
    draw(cx);
    cx.simulate_keystrokes("f6");
    draw(cx);
    app.update_in(cx, |app, window, cx| {
        assert!(
            app.input.focus_handle(cx).is_focused(window),
            "after the last"
        );
    });
    cx.simulate_keystrokes("shift-f6");
    draw(cx);
    assert_eq!(at(&app, cx), Some(key(3)));
    cx.simulate_keystrokes(&crate::keymap::here("ctrl-w"));
    draw(cx);
    app.update(cx, |app, _| assert_eq!(open(app), [key(2)]));
}

#[gpui_kit::test]
fn streamed_text_draws_only_what_is_in_sight_and_once_a_frame(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 6, 800.);
    // Two more than have room: tabs.
    for n in [8, 9] {
        hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(n))));
    }
    draw(cx);
    let seen = app.update(cx, |app, cx| {
        let all: Vec<Key> = open(app);
        for k in &all {
            let Key::Thread(id) = k else { continue };
            app.kids.tl.entry(id.clone()).or_default();
        }
        app.kids.brief.clear();
        app.panes_in_sight(cx)
    });
    assert!(seen.len() < 8, "some are behind tabs: {}", seen.len());
    let hidden = app.update(cx, |app, _| {
        let mut all = open(app).into_iter();
        all.find(|k| !seen.contains(k)).unwrap()
    });
    let number = |k: &Key| match k {
        Key::Thread(id) => id.0[1..].parse::<i64>().unwrap(),
        Key::Agent(_) => unreachable!(),
    };
    draw(cx);

    // Nothing at work changes nothing: no draws.
    let was = draws();
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    assert_eq!(draws() - was, 0, "at rest");

    let was = draws();
    hear(&app, cx, text(number(&hidden)));
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(draws() - was, 0, "out of sight");

    // 60 pieces of 4 threads in one frame: each panel is drawn once.
    app.update(cx, |app, _| {
        app.kids.panes.text.at = Some(Instant::now() + Duration::from_secs(60));
    });
    let was = DRAWN.with_borrow(|d| d.clone());
    for i in 0..60 {
        hear(&app, cx, text(number(&seen[i % seen.len()])));
    }
    cx.executor().advance_clock(Duration::from_millis(80));
    cx.run_until_parked();
    DRAWN.with_borrow(|now| {
        for k in &seen {
            assert_eq!(
                now.get(k).unwrap_or(&0) - was.get(k).unwrap_or(&0),
                1,
                "{k:?}"
            );
        }
        assert_eq!(now.get(&hidden), was.get(&hidden));
    });
}

#[gpui_kit::test]
fn a_request_shows_in_the_panel_while_it_is_in_sight(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 1, 800.);
    app.update(cx, |app, _| {
        app.threads[1].status = ThreadStatus::NeedsYou;
        let tl = app.kids.tl.entry(tid(2)).or_default();
        tl.apply(Event::ApprovalRequested {
            thread_id: tid(2),
            approval_id: ApprovalId("a".into()),
            tool_name: "Bash".into(),
            input_summary: "ls".into(),
            input_json: "{}".into(),
            call_id: None,
        });
    });
    app.update(cx, |app, cx| {
        assert!(app.kid_beside(&tid(2), cx), "so the strip leaves it out");
    });
    app.update_in(cx, |app, window, cx| {
        app.set_panel_tab(PanelTab::Diff, window, cx);
    });
    app.update(cx, |app, cx| {
        assert_eq!(app.asking(cx), [tid(2)], "the chat says so");
    });
}

#[gpui_kit::test]
fn a_new_threads_draft_has_no_panels(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    app.update_in(cx, |app, window, cx| app.new_draft_here(window, cx));
    draw(cx);
    app.update(cx, |app, cx| {
        assert!(app.panes_in_sight(cx).is_empty());
        assert!(!app.has_threads());
    });
}

#[gpui_kit::test]
fn panels_opened_with_the_chat_have_their_tab_and_are_kept(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    app.update_in(cx, |app, window, cx| {
        app.settings.thread_panels.clear();
        app.settings.places = Default::default();
        app.kids.panes = Default::default();
        app.ensure_panes(window, cx);
    });
    draw(cx);
    app.update(cx, |app, _| {
        assert!(app.settings.places.place(PanelTab::Thread).is_some());
        assert_eq!(app.settings.thread_panels[0].open, [tid(2), tid(3)]);
    });
}

#[gpui_kit::test]
fn the_first_thread_of_a_chat_does_not_turn_the_tool_panel_to_it(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 0, 800.);
    // The tab was left in front by another chat.
    app.update(cx, |app, cx| {
        app.settings.places.add(PanelTab::Thread);
        assert!(app.settings.places.on_show(PanelTab::Thread));
        cx.notify();
    });
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(2))));
    draw(cx);
    app.update(cx, |app, _| {
        assert!(!app.settings.places.on_show(PanelTab::Thread));
        assert!(app.has_dot(PanelTab::Thread));
    });
}

#[gpui_kit::test]
fn the_keyboard_goes_to_the_chat_when_its_panel_goes(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    cx.simulate_keystrokes("f6");
    draw(cx);
    let mut gone = kid(2);
    gone.archived = true;
    hear(&app, cx, NetEvent::Event(Event::ThreadUpdated(gone)));
    draw(cx);
    app.update_in(cx, |app, window, cx| {
        assert_eq!(open(app), [key(3)]);
        assert!(app.input.focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn a_panel_narrower_than_the_least_shows_one_thread(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    app.update_in(cx, |app, window, cx| {
        // Another group of tools beside theirs.
        let beside = Spot::Split(Edge::Left, PanelTab::Thread);
        app.send_tool(PanelTab::Files, beside, window, cx);
    });
    cx.simulate_resize(size(px(1090.), px(980.)));
    draw(cx);
    app.update(cx, |app, cx| {
        assert!(!app.boards.narrow);
        assert_eq!(app.panes_in_sight(cx).len(), 1)
    });
}

#[gpui_kit::test]
fn an_enlarged_panel_survives_a_window_made_tiny(cx: &mut TestAppContext) {
    for n in [1, 3] {
        let (app, _asked, cx) = rig(cx, n, 800.);
        cx.simulate_keystrokes("f6");
        draw(cx);
        cx.simulate_keystrokes("shift-escape");
        draw(cx);
        for width in [640., 1800.] {
            cx.simulate_resize(size(px(width), px(500.)));
            draw(cx);
        }
        cx.simulate_resize(size(px(640.), px(500.)));
        draw(cx);
        // The chat or the tools there, one at a time.
        app.update(cx, |app, cx| assert!(app.panes_in_sight(cx).is_empty()));
        cx.simulate_keystrokes(&crate::keymap::here("ctrl-shift-d"));
        draw(cx);
        cx.simulate_keystrokes("shift-escape");
        draw(cx);
        app.update(cx, |app, cx| assert!(!app.panes_in_sight(cx).is_empty()));
    }
}

#[gpui_kit::test]
fn opening_a_panel_while_another_is_enlarged_ends(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 800.);
    cx.simulate_keystrokes("f6");
    draw(cx);
    cx.simulate_keystrokes("shift-escape");
    draw(cx);
    // One further down has no panel until it is asked for.
    let mut nested = kid(5);
    nested.parent_id = Some(tid(2));
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(nested)));
    app.update_in(cx, |app, window, cx| app.show_pane(tid(5), window, cx));
    draw(cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx), [key(5)]));
}

#[gpui_kit::test]
fn the_menu_lists_the_active_first_and_folds_the_finished(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 800.);
    app.update(cx, |app, _| {
        let done = |n: i64| {
            let mut t = kid(n);
            t.status = ThreadStatus::Idle;
            t.updated_at = n;
            t
        };
        // Beside the two with a panel, which now are done: seven finished, one of them settled,
        // one that works and one that asks.
        for t in &mut app.threads[1..] {
            t.status = ThreadStatus::Idle;
            t.updated_at = 0;
        }
        app.threads.extend((10..17).map(done));
        app.threads.last_mut().unwrap().settled_at = Some(1);
        let mut asks = kid(20);
        asks.status = ThreadStatus::NeedsYou;
        // The one that asks is under a finished one, which comes up with it.
        asks.parent_id = Some(tid(10));
        app.threads.extend([kid(30), asks]);

        let rows = app.menu_rows();
        let shown: Vec<_> = rows.shown.iter().map(|(d, t)| (*d, t.id.clone())).collect();
        let want = [
            (0, 10),
            (1, 20),
            (0, 30),
            (0, 15),
            (0, 14),
            (0, 13),
            (0, 12),
            (0, 11),
        ];
        let open = [(0, 3), (0, 2)];
        let ids = |of: &[(usize, i64)]| of.iter().map(|(d, n)| (*d, tid(*n))).collect::<Vec<_>>();
        assert_eq!(shown[..8], ids(&want));
        assert_eq!(shown.len(), 10);
        assert!(ids(&open).iter().all(|o| shown[8..].contains(o)));
        assert_eq!(
            rows.finished
                .iter()
                .map(|t| t.id.clone())
                .collect::<Vec<_>>(),
            [tid(16)]
        );
        assert_eq!((rows.needs, rows.working), (1, 1));
    });
    assert_eq!(super::threads_label(0, 0), "Threads");
    assert_eq!(super::threads_label(0, 2), "Threads 2 working");
    assert_eq!(super::threads_label(1, 2), "Threads 1 needs you");
}

/// Behind the "…" of a panel is what the list offers for a thread.
#[gpui_kit::test]
fn a_panel_opens_its_thread_in_full_and_manages_it(cx: &mut TestAppContext) {
    let (app, asked, cx) = rig(cx, 1, 700.);
    app.update_in(cx, |app, window, cx| app.open_kid_panel(tid(2), window, cx));
    draw(cx);
    draw(cx);
    let choose = |keys: &str, cx: &mut VisualTestContext| {
        // The last of the buttons: the one to close, the one to enlarge, "…".
        let close = cx.debug_bounds("close-pane").expect("the panel's buttons");
        let more = close.center() + gpui_kit::point((close.size.width + px(4.)) * 2., px(0.));
        cx.simulate_click(more, Default::default());
        cx.run_until_parked();
        draw(cx);
        cx.simulate_keystrokes(keys);
        cx.run_until_parked();
        draw(cx);
    };
    // Open in full, Rename…, New sub-thread, Fork thread, Project settings…, Settle.
    choose("down down enter", cx);
    assert!(cx.update(|window, cx| {
        use gpui_kit::component::WindowExt as _;
        let asks = window.has_active_dialog(cx);
        window.close_all_dialogs(cx);
        asks
    }));
    draw(cx);
    app.update(cx, |app, _| app.threads[1].status = ThreadStatus::Idle);
    while asked.try_recv().is_ok() {}
    choose("down down down down down down enter", cx);
    let all = std::iter::from_fn(|| asked.try_recv().ok());
    let settles = |c: Cmd| matches!(c.req, bunshn_protocol::Request::SettleThread { .. });
    assert_eq!(all.map(settles).filter(|s| *s).count(), 1);
    choose("down enter", cx);
    assert_eq!(
        app.read_with(cx, |app, _| app.selected.clone()),
        Some(tid(2))
    );
}
