use std::cell::RefCell;
use std::collections::HashMap;
use std::time::{Duration, Instant};

use bunshn_protocol::{
    ApprovalId, EphemeralEvent, Event, Thread, ThreadId, ThreadOrigin, ThreadStatus,
};
use gpui_kit::component::dock::{InsertTarget, PanelId};
use gpui_kit::{
    Bounds, Entity, Focusable as _, MouseButton, Pixels, Point, TestAppContext, VisualTestContext,
    point, px, size,
};

use super::{Key, Node};
use crate::BunshnApp;
use crate::drawn::{main_window, project, working};
use crate::net::{Cmd, NetEvent};
use crate::place::{Spot, Strip};
use crate::settings::PanelTab;
use bunshn_client::layout::Edge;

mod output;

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
    beside(&app, cx);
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

    app.update_in(cx, |app, window, cx| app.arrange_panes(true, window, cx));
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
    beside(&app, cx);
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

    // The time of those at work goes on, where it is in sight.
    let was = draws();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(draws() - was, seen.len(), "at work");
    // Nothing at work changes nothing: no draws.
    app.update(cx, |app, cx| {
        let all = app.threads.iter_mut();
        all.for_each(|t| t.status = ThreadStatus::Idle);
        cx.notify();
    });
    draw(cx);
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
    beside(&app, cx);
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
    beside(&app, cx);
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
    assert_eq!(super::active(0, 0), None);
    assert_eq!(super::active(0, 2).unwrap(), "2 working");
    assert_eq!(super::active(1, 2).unwrap(), "1 needs you");
}

/// Behind the "…" of a panel is what the list offers for a thread.
#[gpui_kit::test]
fn a_panel_opens_its_thread_in_full_and_manages_it(cx: &mut TestAppContext) {
    let (app, asked, cx) = rig(cx, 1, 700.);
    app.update_in(cx, |app, window, cx| app.open_kid_panel(tid(2), window, cx));
    draw(cx);
    draw(cx);
    let choose = |keys: &str, cx: &mut VisualTestContext| {
        let more = cx.debug_bounds("pane-more").expect("its button").center();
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

/// Nobody arranged this chat: its sub-threads stand side by side, as the user picked.
fn beside(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
    app.update_in(cx, |app, window, cx| app.arrange_panes(true, window, cx));
    draw(cx);
}

/// The next start of the app, with the settings as their file has them.
fn restart(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
    app.update_in(cx, |app, window, cx| {
        let file = serde_json::to_string(&app.settings).unwrap();
        app.settings = serde_json::from_str(&file).unwrap();
        app.kids.panes = Default::default();
        app.ensure_panes(window, cx);
    });
    draw(cx);
}

fn tabs(all: &[i64], front: usize) -> Node<Key> {
    Node::Tabs {
        panes: all.iter().copied().map(key).collect(),
        front,
    }
}

#[gpui_kit::test]
fn sub_threads_are_tabs_and_a_new_one_stays_behind(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4], 0));
    // What the user opens comes to the front.
    app.update_in(cx, |app, window, cx| app.open_kid_panel(tid(3), window, cx));
    draw(cx);
    app.update_in(cx, |app, window, cx| app.focus_pane(&key(3), window, cx));
    draw(cx);
    cx.simulate_input("wo");
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(5))));
    draw(cx);
    cx.simulate_input("rd");
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4, 5], 1));
    app.update_in(cx, |app, window, cx| {
        assert_eq!(app.panes_in_sight(cx), [key(3)]);
        assert_eq!(app.keyboard_pane(window, cx), Some(key(3)));
        let input = app.kids.boxes[&tid(3)].input.clone();
        assert_eq!(input.read(cx).value(), "word");
    });
    // The one in front is still there after a restart, and its neighbour is once it is closed.
    restart(&app, cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4, 5], 1));
    app.update_in(cx, |app, window, cx| app.close_pane(&key(3), window, cx));
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 4, 5], 1));
}

#[gpui_kit::test]
fn the_menu_arranges_at_once_and_is_kept_for_the_chats_nobody_arranged(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    let checks = |app: &Entity<BunshnApp>, cx: &mut VisualTestContext| {
        app.read_with(cx, |app, _| [false, true].map(|b| app.arranges(b)))
    };
    assert_eq!(checks(&app, cx), [true, false]);
    beside(&app, cx);
    assert_eq!(tree(&app, cx).groups().len(), 3);
    assert_eq!(checks(&app, cx), [false, true]);
    restart(&app, cx);
    assert_eq!(tree(&app, cx).groups().len(), 3);
    // By hand: neither. Then the one in use is in front.
    drag_to_tab(&app, cx, key(4), key(2));
    assert_eq!(checks(&app, cx), [false, false]);
    app.update_in(cx, |app, window, cx| {
        app.kids.panes.last = Some(key(3));
        app.arrange_panes(false, window, cx);
    });
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4], 1));
    assert_eq!(checks(&app, cx), [true, false]);
    restart(&app, cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4], 1));
}

/// Written before there were tabs by default.
#[gpui_kit::test]
fn an_arrangement_of_before_is_kept_only_if_it_was_made_by_hand(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 1200.);
    for arranged in [true, false] {
        app.update(cx, |app, _| {
            let was = r#"[{"chat":"t1","arranged":ARRANGED,"open":["t2","t3"],"seen":["t2","t3"],
                "tree":{"Split":{"across":true,"parts":[[null,{"Tabs":{"panes":["t3"],"front":0}}],
                [null,{"Tabs":{"panes":["t2"],"front":0}}]]}}}]"#;
            let was = was.replace("ARRANGED", &arranged.to_string());
            app.settings.thread_panels = serde_json::from_str(&was).unwrap();
        });
        restart(&app, cx);
        let now = tree(&app, cx);
        match arranged {
            true => assert_eq!((now.groups().len(), now.panes()), (2, vec![key(3), key(2)])),
            false => assert_eq!(now.groups().len(), 1),
        }
    }
}

#[gpui_kit::test]
fn tabs_in_another_order_are_still_tabs(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    drag_to_tab(&app, cx, key(2), key(4));
    assert_eq!(tree(&app, cx), tabs(&[3, 4, 2], 2));
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(5))));
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&[3, 4, 2, 5], 2));
}

/// A request behind another tab is said in the chat, and the tab is not read.
#[gpui_kit::test]
fn what_a_covered_tab_asks_is_announced_and_not_seen(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 1200.);
    app.update(cx, |app, cx| {
        for t in &mut app.threads[1..] {
            t.unread_at = Some(1);
        }
        app.threads[2].status = ThreadStatus::NeedsYou;
        let tl = app.kids.tl.entry(tid(3)).or_default();
        tl.apply(Event::ApprovalRequested {
            thread_id: tid(3),
            approval_id: ApprovalId("a".into()),
            tool_name: "Bash".into(),
            input_summary: "ls".into(),
            input_json: "{}".into(),
            call_id: None,
        });
        cx.notify();
    });
    draw(cx);
    app.update_in(cx, |app, window, cx| {
        app.mark_read(window, cx);
        assert!(!app.kid_beside(&tid(3), cx));
        assert_eq!(app.asking(cx), [tid(3)], "the chat says so");
        let unread = |n: usize| app.threads[n].unread_at.is_some();
        assert_eq!((unread(1), unread(2)), (false, true));
        app.open_kid_panel(tid(3), window, cx);
    });
    draw(cx);
    app.update(cx, |app, cx| {
        assert!(app.kid_beside(&tid(3), cx));
        assert!(app.threads[2].unread_at.is_none());
    });
}

fn at(cx: &mut VisualTestContext, of: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(of).unwrap_or_else(|| panic!("no {of}"))
}

fn press(cx: &mut VisualTestContext, of: &'static str, button: MouseButton) {
    let on = at(cx, of).center();
    cx.simulate_mouse_down(on, button, Default::default());
    cx.simulate_mouse_up(on, button, Default::default());
    draw(cx);
}

fn drag(cx: &mut VisualTestContext, from: &'static str, to: Point<Pixels>) {
    let (from, left) = (at(cx, from).center(), MouseButton::Left);
    cx.simulate_mouse_down(from, left, Default::default());
    for on in [from + point(px(6.), px(6.)), to, to] {
        cx.simulate_mouse_move(on, left, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.simulate_mouse_up(to, left, Default::default());
    draw(cx);
}

/// The sub-threads' tabs look and work as the tools' tabs above them.
#[gpui_kit::test]
fn the_tabs_are_as_those_of_the_tools(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    app.update_in(cx, |app, window, cx| {
        let under = Spot::Split(Edge::Under, PanelTab::Thread);
        app.send_tool(PanelTab::Files, under, window, cx);
    });
    draw(cx);
    // A row of tools that is not at the top of the window, and theirs.
    assert_eq!(
        at(cx, "tab-Files").size.height,
        at(cx, "tab-t2").size.height
    );
    // Only the one in front has an "x".
    assert!(cx.debug_bounds("close-tab-t2").is_some());
    assert!(cx.debug_bounds("close-tab-t3").is_none());
    press(cx, "tab-t3", MouseButton::Left);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4], 1));
    press(cx, "tab-t2", MouseButton::Middle);
    assert_eq!(tree(&app, cx), tabs(&[3, 4], 0));
    press(cx, "close-tab-t3", MouseButton::Left);
    assert_eq!(tree(&app, cx), tabs(&[4], 0));
    // One alone has the same row, and nothing that it could be enlarged over.
    for there in ["tab-t4", "close-tab-t4", "threads-menu", "pane-more"] {
        at(cx, there);
    }
    assert!(cx.debug_bounds("max-pane").is_none());
    press(cx, "close-tab-t4", MouseButton::Left);
    at(cx, "threads-menu");
}

#[gpui_kit::test]
fn a_tab_is_dragged_along_its_row_to_an_edge_and_back(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    let to = at(cx, "tab-t4").center();
    drag(cx, "tab-t2", to);
    assert_eq!(tree(&app, cx), tabs(&[3, 4, 2], 2));
    app.read_with(cx, |app, _| assert!(!app.kids.panes.arranged));
    // Side by side each has the row; both can fill the room.
    let edge = at(cx, "pane-more").center() + point(px(0.), px(300.));
    drag(cx, "tab-t3", edge);
    let now = tree(&app, cx);
    assert_eq!(now.groups(), [(&[key(4), key(2)][..], 1), (&[key(3)], 0)]);
    press(cx, "max-pane", MouseButton::Left);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx).len(), 1));
    press(cx, "max-pane", MouseButton::Left);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx).len(), 2));
    // Onto the other row.
    let row = at(cx, "tab-t4").center();
    drag(cx, "tab-t3", row);
    assert_eq!(tree(&app, cx).groups().len(), 1);
}

/// The sub-threads' tabs that are drawn, in the order they stand, and that each is whole: between
/// the row's start and what comes after the tabs, none over another.
fn whole(cx: &mut VisualTestContext, all: std::ops::RangeInclusive<i64>) -> Vec<i64> {
    let row = at(cx, "pane-row");
    let mut drawn: Vec<(Bounds<Pixels>, i64)> = all
        .filter_map(|n| {
            let tab: &'static str = format!("tab-t{n}").leak();
            Some((cx.debug_bounds(tab)?, n))
        })
        .collect();
    drawn.sort_by(|a, b| a.0.left().partial_cmp(&b.0.left()).unwrap());
    let mut from = row.left();
    for (tab, n) in &drawn {
        assert!(tab.left() >= from, "t{n} is over the one before it");
        from = tab.right();
    }
    if let Some(more) = cx.debug_bounds("more-tabs") {
        assert!(more.left() >= from - px(0.5), "right after the last tab");
        assert!(more.left() - from < px(8.), "right after the last tab");
        from = more.right();
    }
    let plus = at(cx, "threads-menu");
    assert!(plus.left() >= from - px(0.5) && plus.left() - from < px(8.));
    assert!(plus.right() <= row.right());
    let middle = (plus.center().y - row.center().y).abs();
    assert!(middle <= px(1.), "{middle}");
    drawn.into_iter().map(|(_, n)| n).collect()
}

#[gpui_kit::test]
fn of_more_tabs_than_fit_none_is_cut_off_and_the_rest_are_behind_a_button(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 12, 1200.);
    let mut most = 0;
    for width in [360., 420., 510., 640., 777., 900., 1200.] {
        app.update(cx, |app, cx| {
            widen(app, width);
            cx.notify();
        });
        draw(cx);
        let shown = whole(cx, 2..=13);
        let first: Vec<i64> = (2..).take(shown.len()).collect();
        assert_eq!(shown, first, "{width}");
        assert!(shown.len() >= most && !shown.is_empty(), "{width}");
        most = shown.len();
        let more: &'static str = format!("{}-more", 12 - shown.len()).leak();
        at(cx, more);
    }
    assert!(most > 3, "{most}");
    // All fit.
    app.update_in(cx, |app, window, cx| {
        for n in 5..=13 {
            app.close_pane(&key(n), window, cx);
        }
    });
    draw(cx);
    assert_eq!(whole(cx, 2..=13), [2, 3, 4]);
    assert!(cx.debug_bounds("more-tabs").is_none());
}

#[gpui_kit::test]
fn the_tab_in_front_is_shown_and_the_others_stay_where_they_are(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 12, 800.);
    let all: Vec<i64> = (2..=13).collect();
    let before = whole(cx, 2..=13);
    app.update_in(cx, |app, window, cx| {
        app.open_kid_panel(tid(12), window, cx)
    });
    draw(cx);
    let now = whole(cx, 2..=13);
    let (last, rest) = now.split_last().unwrap();
    assert_eq!(*last, 12, "in the last place");
    assert!(before.starts_with(rest));
    assert_eq!(tree(&app, cx), tabs(&all, 10), "the order is the user's");
    // A click on one that is shown moves none.
    press(cx, "tab-t2", MouseButton::Left);
    assert_eq!(tree(&app, cx), tabs(&all, 0));
    assert_eq!(whole(cx, 2..=13), now);
    // Another hidden one takes that place.
    app.update_in(cx, |app, window, cx| app.open_kid_panel(tid(9), window, cx));
    draw(cx);
    let now = whole(cx, 2..=13);
    assert_eq!(now.last(), Some(&9));
    assert!(!now.contains(&12));
}

#[gpui_kit::test]
fn the_button_has_the_dot_of_a_hidden_tab_that_waits(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 12, 800.);
    let wait = |cx: &mut VisualTestContext, n: usize, status: ThreadStatus| {
        app.update(cx, |app, cx| {
            app.threads[n].status = status;
            cx.notify();
        });
        draw(cx);
    };
    assert!(cx.debug_bounds("dot-more").is_none());
    // "t3", which is shown, has its own.
    wait(cx, 2, ThreadStatus::NeedsYou);
    at(cx, "dot-t3");
    assert!(cx.debug_bounds("dot-more").is_none());
    wait(cx, 12, ThreadStatus::NeedsYou);
    at(cx, "dot-more");
    wait(cx, 12, ThreadStatus::Working);
    assert!(cx.debug_bounds("dot-more").is_none());
    // So has one with an unsent message its pencil.
    assert!(cx.debug_bounds("unsent-more").is_none());
    app.update_in(cx, |app, window, cx| {
        app.restore(crate::unsent::message(tid(13), "later".into()), window, cx);
        cx.notify();
    });
    draw(cx);
    at(cx, "unsent-more");
}

#[gpui_kit::test]
fn a_tab_picked_from_the_list_comes_to_the_front_and_the_user_types_on(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 12, 800.);
    let all: Vec<i64> = (2..=13).collect();
    app.update_in(cx, |app, window, cx| {
        app.input.update(cx, |i, cx| i.focus(window, cx))
    });
    draw(cx);
    let in_chat = |cx: &mut VisualTestContext| {
        app.update_in(cx, |app, window, cx| {
            app.input.focus_handle(cx).is_focused(window)
        })
    };
    // All are in it, with the room that it has.
    press(cx, "more-tabs", MouseButton::Left);
    for row in ["pick-t2", "pick-t3", "pick-t7"] {
        at(cx, row);
    }
    press(cx, "pick-t7", MouseButton::Left);
    assert_eq!(tree(&app, cx), tabs(&all, 5));
    assert!(in_chat(cx));
    assert!(cx.debug_bounds("pick-t2").is_none(), "closed");
    // With the keys; Esc changes nothing.
    press(cx, "more-tabs", MouseButton::Left);
    cx.simulate_keystrokes("down down enter");
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&all, 1));
    assert!(in_chat(cx));
    press(cx, "more-tabs", MouseButton::Left);
    cx.simulate_keystrokes("down escape");
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&all, 1));
    assert!(in_chat(cx) && cx.debug_bounds("pick-t2").is_none());
    // A second press on the button closes it.
    press(cx, "more-tabs", MouseButton::Left);
    press(cx, "more-tabs", MouseButton::Left);
    assert!(cx.debug_bounds("pick-t2").is_none() && in_chat(cx));
    // The button is reached with Tab, and has the keyboard again afterwards.
    let opens = |cx: &mut VisualTestContext| {
        cx.simulate_keystrokes("enter");
        cx.simulate_event(gpui_kit::KeyUpEvent {
            keystroke: gpui_kit::Keystroke::parse("enter").unwrap(),
        });
        draw(cx);
        let opens = cx.debug_bounds("pick-t2").is_some();
        cx.simulate_keystrokes("escape");
        draw(cx);
        assert!(cx.debug_bounds("pick-t2").is_none());
        opens
    };
    let found = (0..30).find(|k| {
        app.update_in(cx, |app, window, cx| {
            window.focus(app.boards.focus(PanelTab::Thread), cx)
        });
        draw(cx);
        for _ in 0..=*k {
            cx.simulate_keystrokes("tab");
            draw(cx);
        }
        opens(cx)
    });
    assert!(found.is_some() && opens(cx));
    // Who wrote in the panel that is covered now writes in the one that covers it.
    app.update_in(cx, |app, window, cx| app.focus_pane(&key(3), window, cx));
    draw(cx);
    press(cx, "more-tabs", MouseButton::Left);
    press(cx, "pick-t7", MouseButton::Left);
    assert!(types_in(&app, cx, 7));
}

#[gpui_kit::test]
fn the_list_stays_open_while_tabs_come_and_go(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 8, 600.);
    press(cx, "more-tabs", MouseButton::Left);
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(10))));
    app.update(cx, |app, cx| {
        app.threads[2].status = ThreadStatus::NeedsYou;
        cx.notify();
    });
    draw(cx);
    at(cx, "pick-t10");
    at(cx, "pick-dot-t3");
    press(cx, "pick-t10", MouseButton::Left);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4, 5, 6, 7, 8, 9, 10], 8));
    // In a group beside another, where the dock is made anew.
    beside(&app, cx);
    for n in 3..=9 {
        drag_to_tab(&app, cx, key(n), key(2));
    }
    press(cx, "more-tabs", MouseButton::Left);
    app.update_in(cx, |app, window, cx| app.close_pane(&key(6), window, cx));
    draw(cx);
    assert!(cx.debug_bounds("pick-t6").is_none());
    press(cx, "pick-t4", MouseButton::Left);
    app.update(cx, |app, cx| {
        assert_eq!(app.panes_in_sight(cx), [key(4), key(10)])
    });
}

#[gpui_kit::test]
fn of_an_arrangement_without_room_the_others_are_in_the_row(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 800.);
    beside(&app, cx);
    app.update_in(cx, |app, window, cx| {
        let beside = Spot::Split(Edge::Left, PanelTab::Thread);
        app.send_tool(PanelTab::Files, beside, window, cx);
    });
    cx.simulate_resize(size(px(1090.), px(980.)));
    draw(cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx).len(), 1));
    press(cx, "more-tabs", MouseButton::Left);
    press(cx, "pick-t4", MouseButton::Left);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx), [key(4)]));
    at(cx, "tab-t4");
}

/// The tools' row works the same.
#[gpui_kit::test]
fn of_more_tools_than_fit_the_rest_are_behind_a_button(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 420.);
    let tools = [
        PanelTab::Diff,
        PanelTab::Files,
        PanelTab::Terminal,
        PanelTab::Thread,
        PanelTab::Scratch,
    ];
    app.update_in(cx, |app, window, cx| {
        app.settings.places = crate::place::Places::docked(&tools);
        app.settings.tab_labels = crate::settings::TabLabels::Text;
        app.set_panel_tab(PanelTab::Diff, window, cx);
        app.input.update(cx, |i, cx| i.focus(window, cx));
    });
    draw(cx);
    let (bar, more) = (at(cx, "group-bar"), at(cx, "more-tabs"));
    let plus = at(cx, "tools-menu");
    let whole = |cx: &mut VisualTestContext| {
        let tabs = tools.map(|t| cx.debug_bounds(format!("tab-{}", t.label()).leak()));
        let shown: Vec<_> = tabs.into_iter().flatten().collect();
        let fits = |t: &Bounds<Pixels>| t.left() >= bar.left() && t.right() <= plus.left();
        assert!(shown.iter().all(fits) && !shown.is_empty());
        shown.len()
    };
    assert!(whole(cx) < tools.len());
    assert!(more.right() <= plus.left() + px(0.5));
    assert!(cx.debug_bounds("tab-Scratchpad").is_none());
    press(cx, "more-tabs", MouseButton::Left);
    press(cx, "pick-Scratchpad", MouseButton::Left);
    at(cx, "tab-Scratchpad");
    whole(cx);
    app.update_in(cx, |app, window, cx| {
        assert!(app.settings.places.on_show(PanelTab::Scratch));
        assert_eq!(app.settings.places.tabs(Strip::Dock), tools);
        assert!(app.input.focus_handle(cx).is_focused(window));
    });
    // Neither a shell nor a file that an agent shows takes the keyboard from the chat.
    for (tool, row) in [
        (PanelTab::Terminal, "pick-Terminal"),
        (PanelTab::Files, "pick-Files"),
    ] {
        app.update(cx, |app, cx| {
            let file = bunshn_protocol::ShownPlace::File {
                path: "a.rs".into(),
                line: None,
            };
            app.offer_tab(PanelTab::Files, Some((tid(1), file)), cx);
        });
        draw(cx);
        press(cx, "more-tabs", MouseButton::Left);
        press(cx, row, MouseButton::Left);
        app.update_in(cx, |app, window, cx| {
            assert!(app.settings.places.on_show(tool));
            assert!(app.input.focus_handle(cx).is_focused(window), "{row}");
        });
    }
    // From the tool that is covered it goes to the shell.
    app.update_in(cx, |app, window, cx| {
        window.focus(app.boards.focus(PanelTab::Files), cx)
    });
    draw(cx);
    press(cx, "more-tabs", MouseButton::Left);
    press(cx, "pick-Terminal", MouseButton::Left);
    app.update_in(cx, |app, window, _| {
        assert!(app.term_focus.is_focused(window))
    });
}

#[gpui_kit::test]
fn the_narrowest_row_of_tools_keeps_clear_of_its_buttons(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 360.);
    use crate::settings::TabLabels;
    for labels in [TabLabels::Both, TabLabels::Text, TabLabels::Icons] {
        for front in [PanelTab::Diff, PanelTab::Scratch] {
            app.update_in(cx, |app, window, cx| {
                let tools = [PanelTab::Diff, PanelTab::Files, PanelTab::Terminal];
                let all = [&tools[..], &[PanelTab::Thread, PanelTab::Scratch]].concat();
                app.settings.places = crate::place::Places::docked(&all);
                app.settings.tab_labels = labels;
                app.set_panel_tab(front, window, cx);
            });
            draw(cx);
            let bar = at(cx, "group-bar");
            let plus = at(cx, "tools-menu");
            let (max, hide) = (at(cx, "max-panel"), at(cx, "panel-toggle"));
            // On a Mac the window's own buttons are not in this row, and all icons fit.
            match cx.debug_bounds("more-tabs") {
                Some(more) => assert!(more.right() <= plus.left() + px(0.5)),
                None => assert_eq!(crate::chrome::reserved_right(), 0., "{labels:?}"),
            }
            assert!(plus.right() <= max.left() + px(0.5), "{labels:?}");
            let free = px(crate::chrome::reserved_right());
            assert!(hide.right() <= bar.right() - free, "{labels:?}");
            at(cx, format!("tab-{}", front.label()).leak());
            at(cx, format!("close-tab-{}", front.label()).leak());
        }
    }
}

/// The dot of the tools: behind another tab there is something to look at.
#[gpui_kit::test]
fn a_covered_tab_with_news_has_the_dot(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 1200.);
    app.update(cx, |app, _| {
        assert!(!app.pane_dot(&key(3)), "it only works");
        app.threads[2].status = ThreadStatus::NeedsYou;
        assert!(app.pane_dot(&key(3)));
        app.threads[2].status = ThreadStatus::Idle;
        assert!(!app.pane_dot(&key(3)));
        app.threads[2].unread_at = Some(1);
        assert!(app.pane_dot(&key(3)));
    });
}

/// What is typed goes to the box of thread `n`.
fn types_in(app: &Entity<BunshnApp>, cx: &mut VisualTestContext, n: i64) -> bool {
    app.update_in(cx, |app, window, cx| {
        let input = app.kids.boxes[&tid(n)].input.clone();
        input.focus_handle(cx).is_focused(window)
    })
}

#[gpui_kit::test]
fn closing_another_tab_leaves_the_keyboard_where_it_is(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 4, 1200.);
    app.update_in(cx, |app, window, cx| app.focus_pane(&key(2), window, cx));
    draw(cx);
    press(cx, "tab-t3", MouseButton::Middle);
    assert_eq!(tree(&app, cx), tabs(&[2, 4, 5], 0));
    assert!(types_in(&app, cx, 2), "one behind");
    beside(&app, cx);
    app.update_in(cx, |app, window, cx| app.focus_pane(&key(2), window, cx));
    draw(cx);
    press(cx, "close-tab-t4", MouseButton::Left);
    app.read_with(cx, |app, _| assert_eq!(open(app), [key(2), key(5)]));
    assert!(types_in(&app, cx, 2), "one beside");
    // Its own: the chat's box takes over.
    press(cx, "tab-t2", MouseButton::Middle);
    app.update_in(cx, |app, window, cx| {
        assert!(app.input.focus_handle(cx).is_focused(window));
    });
}

#[gpui_kit::test]
fn side_by_side_also_while_one_is_enlarged(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    app.update_in(cx, |app, window, cx| {
        app.enlarge(Some(key(2)), window, cx);
    });
    draw(cx);
    beside(&app, cx);
    app.update(cx, |app, cx| assert_eq!(app.panes_in_sight(cx).len(), 3));
}

/// An open menu and where the tabs are scrolled to belong to the group.
#[gpui_kit::test]
fn a_tab_that_comes_or_goes_leaves_the_group_as_it_is(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 2, 1200.);
    let group = |cx: &mut VisualTestContext| {
        app.update(cx, |app, cx| app.group_of(&key(2), cx).expect("there"))
    };
    let was = group(cx);
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(4))));
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4], 0));
    assert_eq!(group(cx), was);
    app.update_in(cx, |app, window, cx| app.close_pane(&key(3), window, cx));
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 4], 0));
    assert_eq!(group(cx), was);
    let shown = app.update(cx, |app, cx| app.read_dock(cx));
    assert_eq!(shown, Some(tabs(&[2, 4], 0)));
}

#[gpui_kit::test]
fn the_tab_pressed_last_is_in_front_as_tabs(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    beside(&app, cx);
    app.update(cx, |app, _| app.kids.panes.last = Some(key(2)));
    press(cx, "tab-t3", MouseButton::Left);
    app.update_in(cx, |app, window, cx| app.arrange_panes(false, window, cx));
    draw(cx);
    assert_eq!(tree(&app, cx), tabs(&[2, 3, 4], 1));
}

#[gpui_kit::test]
fn a_tab_dropped_past_the_last_one_is_last(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    let free = at(cx, "pane-more").center() - point(px(60.), px(0.));
    drag(cx, "tab-t2", free);
    assert_eq!(tree(&app, cx), tabs(&[3, 4, 2], 2));
}

#[gpui_kit::test]
fn the_row_shows_the_dot_and_how_many_need_the_user(cx: &mut TestAppContext) {
    let (app, _asked, cx) = rig(cx, 3, 1200.);
    let quiet = |app: &mut BunshnApp| {
        for t in &mut app.threads[1..] {
            t.status = ThreadStatus::Idle;
        }
    };
    app.update(cx, |app, cx| {
        quiet(app);
        cx.notify();
    });
    draw(cx);
    let bare = at(cx, "threads-menu").size.width;
    assert!(cx.debug_bounds("dot-t3").is_none());
    app.update(cx, |app, cx| {
        for t in &mut app.threads[1..3] {
            t.status = ThreadStatus::NeedsYou;
        }
        cx.notify();
    });
    draw(cx);
    assert!(
        at(cx, "threads-menu").size.width > bare + px(40.),
        "2 need you"
    );
    at(cx, "dot-t3");
    assert!(cx.debug_bounds("dot-t2").is_none(), "it is in front");
}

/// "t1" is a main thread whose threads have rows of their own: one at work (2) with a part (31),
/// six finished and a fork. "t50" is another chat.
fn starter(
    cx: &mut TestAppContext,
    orchestrator: bool,
) -> (Entity<BunshnApp>, &mut VisualTestContext) {
    let (app, _asked, cx) = rig(cx, 0, 800.);
    app.update_in(cx, |app, _, _| {
        let env = app.envs[0].cfg.id.clone();
        let mut main = working(1);
        if orchestrator {
            main.project_id.0 = bunshn_protocol::ORCHESTRATOR_PROJECT.into();
        } else {
            let mut only = project("p", "t1");
            only.single_thread = true;
            app.put_project(env, only);
        }
        let done = |n: i64| {
            let mut t = kid(n);
            t.status = ThreadStatus::Idle;
            t
        };
        let mut part = kid(31);
        part.parent_id = Some(tid(2));
        let mut fork = kid(30);
        fork.origin = Some(ThreadOrigin::Fork);
        let mut all = vec![main, kid(2), part, fork, working(50)];
        all.extend((10..16).map(done));
        app.threads = all.into();
    });
    draw(cx);
    (app, cx)
}

fn lists_what_it_started(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) {
    app.update(cx, |app, _| {
        let rows = app.menu_rows();
        let mut all: Vec<_> = rows.shown.iter().map(|(d, t)| (*d, t.id.clone())).collect();
        assert_eq!(all[..2], [(0, tid(2)), (1, tid(31))]);
        all.extend(rows.finished.iter().map(|t| (0, t.id.clone())));
        // Not the fork.
        assert_eq!(all.len(), 8);
        assert!(all.iter().all(|(_, id)| *id != tid(30)));
        assert_eq!((rows.finished.len(), rows.needs, rows.working), (1, 0, 2));
        assert!(app.has_threads());
    });
}

#[gpui_kit::test]
fn the_only_main_thread_lists_what_it_started_and_keeps_their_tabs(cx: &mut TestAppContext) {
    let (app, cx) = starter(cx, false);
    lists_what_it_started(&app, cx);
    // None opens by itself.
    hear(&app, cx, NetEvent::Event(Event::ThreadCreated(kid(4))));
    draw(cx);
    app.update_in(cx, |app, window, cx| {
        assert_eq!(open(app), []);
        app.open_kid_panel(tid(2), window, cx);
        app.select(tid(50), window, cx);
    });
    draw(cx);
    app.update_in(cx, |app, window, cx| {
        assert_eq!(open(app), []);
        app.select(tid(1), window, cx);
    });
    draw(cx);
    app.update(cx, |app, _| assert_eq!(open(app), [key(2)]));
    restart(&app, cx);
    app.update_in(cx, |app, window, cx| {
        assert_eq!(open(app), [key(2)]);
        app.close_pane(&key(2), window, cx);
    });
    restart(&app, cx);
    app.update(cx, |app, _| assert_eq!(open(app), []));
}

#[gpui_kit::test]
fn the_orchestrator_lists_what_it_started(cx: &mut TestAppContext) {
    let (app, cx) = starter(cx, true);
    lists_what_it_started(&app, cx);
}
