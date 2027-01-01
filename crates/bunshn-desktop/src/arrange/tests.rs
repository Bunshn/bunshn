// Not the one of gpui-kit's glob import.
use core::prelude::v1::test;

use bunshn_protocol::{EphemeralEvent, ThreadId};
use gpui_kit::{TestAppContext, VisualTestContext, point, px, size};

use super::*;
use crate::net::NetEvent;
use crate::place::Opens;
use crate::settings::PanelTab::{
    Activity, Code, Context as Session, Diff, Files, Preview, Scratch, Terminal, Thread,
};
use crate::toolwin::tests::Bunshn;

fn hear(b: &mut Bunshn, ev: EphemeralEvent) {
    b.act(|app, window, cx| {
        let env = app.envs[0].cfg.id.clone();
        app.hear(vec![(env, NetEvent::Ephemeral(ev))], window, cx)
    });
}

/// What the app answers an agent that asks for this.
fn asks(b: &mut Bunshn, change: &str) -> Result<String, String> {
    while b.asked.try_recv().is_ok() {}
    hear(
        b,
        EphemeralEvent::ArrangeLayout {
            ask: 7,
            thread_id: ThreadId("t1".into()),
            change: change.into(),
        },
    );
    let mut all = std::iter::from_fn(|| b.asked.try_recv().ok());
    all.find_map(|cmd| match cmd.req {
        Request::LayoutDone { ask: 7, result } => Some(result),
        _ => None,
    })
    .expect("no answer")
}

fn steps(all: &str) -> String {
    format!(r#"{{"steps":[{all}]}}"#)
}

fn at(b: &mut Bunshn) -> VisualTestContext {
    let mut cx = VisualTestContext::from_window(b.main, b.cx);
    cx.simulate_resize(size(px(1600.), px(950.)));
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx
}

fn places(b: &mut Bunshn) -> Places {
    b.act(|app, _, _| app.settings.places.clone())
}

#[gpui_kit::test]
fn an_agent_moves_the_terminal_and_undo_brings_it_back(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Files, Terminal]), cx);
    let before = places(&mut b);
    b.act(|app, window, cx| app.input.update(cx, |i, cx| i.focus(window, cx)));
    let move_it = steps(r#"{"do":"move","tool":"terminal","to":"below"}"#);
    for by_agent in [false, true] {
        let keyboard = b.keyboard();
        let said = asks(&mut b, &move_it).unwrap();
        assert!(
            said.contains("The agent moved Terminal below the chat."),
            "{said}"
        );
        assert_eq!(places(&mut b).place(Terminal), Some(Strip::Below));
        assert!(b.act(|app, _, _| app.in_sight(Terminal) && app.in_sight(Diff)));
        assert_eq!(b.keyboard(), keyboard, "the user types on");
        let mut cx = at(&mut b);
        assert!(cx.debug_bounds("arranged").is_some(), "the line");
        if by_agent {
            asks(&mut b, r#"{"undo":true}"#).unwrap();
        } else {
            let undo = cx.debug_bounds("undo-arranged").expect("Undo");
            cx.simulate_click(undo.center(), Default::default());
        }
        assert_eq!(places(&mut b), before);
        assert!(at(&mut b).debug_bounds("arranged").is_none());
    }
    assert!(asks(&mut b, r#"{"undo":true}"#).is_err(), "nothing is left");
}

#[gpui_kit::test]
fn undo_leaves_what_the_user_changed_since(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Files, Terminal]), cx);
    let change = steps(
        r#"{"do":"move","tool":"terminal","to":"below"},{"do":"close","tool":"files"},
           {"do":"set","setting":"changes.wrap_lines","value":false}"#,
    );
    b.act(|app, window, cx| app.set_wrap(true, window, cx));
    asks(&mut b, &change).unwrap();
    b.act(|app, window, cx| {
        assert!(!app.settings.wrap_code);
        app.send_tool(Terminal, Spot::Split(Edge::Right, Diff), window, cx);
    });
    b.act(|app, window, cx| app.undo_arranged(false, window, cx).unwrap());
    let now = places(&mut b);
    assert_eq!(now.place(Terminal), Some(Strip::Dock), "the user's");
    assert_eq!(now.tree(Strip::Dock).unwrap().groups().len(), 2);
    assert!(now.is_open(Files), "taken back");
    b.act(|app, _, _| assert!(app.settings.wrap_code));
}

#[gpui_kit::test]
fn an_agent_is_refused_what_is_the_users(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Files, Diff]), cx);
    b.type_in_file("mine ");
    let before = places(&mut b);
    // The user types in Files, and the first step is not done either.
    let all = steps(r#"{"do":"open","tool":"terminal"},{"do":"close","tool":"files"}"#);
    let why = asks(&mut b, &all).unwrap_err();
    assert!(why.contains("the user is in Files"), "{why}");
    assert!(asks(&mut b, &steps(r#"{"do":"open","tool":"changes"}"#)).is_err());
    // No such settings.
    for name in ["access_level", "opens", "notify"] {
        let set = format!(r#"{{"do":"set","setting":"{name}","value":true}}"#);
        assert!(asks(&mut b, &steps(&set)).is_err(), "{name}");
    }
    assert_eq!(places(&mut b), before);
    assert!(at(&mut b).debug_bounds("arranged").is_none());
    // A window is the user's to open.
    b.act(|app, window, cx| app.close_panel_tab(Diff, window, cx));
    b.act(|app, window, cx| window.focus(&app.focus, cx));
    b.opens(Opens::Windows);
    let windows = b.there();
    assert!(asks(&mut b, &steps(r#"{"do":"open","tool":"changes"}"#)).is_err());
    assert_eq!(b.there(), windows);
}

#[gpui_kit::test]
fn the_servers_that_ask_are_told_where_the_tools_are(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Terminal]), cx);
    let told = |b: &mut Bunshn| {
        let all: Vec<_> = std::iter::from_fn(|| b.asked.try_recv().ok()).collect();
        let told = all.into_iter().filter_map(|cmd| match cmd.req {
            Request::TellLayout { shows, .. } => Some(shows),
            _ => None,
        });
        told.collect::<Vec<_>>()
    };
    b.act(|app, window, cx| app.send_tool(Files, Spot::Below, window, cx));
    b.second();
    assert_eq!(told(&mut b), [""; 0], "an older server");
    hear(&mut b, EphemeralEvent::TakesLayout);
    let now = told(&mut b);
    assert_eq!(now.len(), 1);
    let now: Value = serde_json::from_str(&now[0]).unwrap();
    assert_eq!(
        now["beside_the_chat"]["groups"]["tools"],
        json!(["changes", "terminal"])
    );
    assert_eq!(now["below_the_chat"]["groups"]["in_front"], "files");
    assert_eq!(now["below_the_chat"]["on_screen"], true);
    b.second();
    assert_eq!(told(&mut b).len(), 0, "nothing changed");
    b.act(|app, window, cx| app.send_tool(Terminal, Spot::Below, window, cx));
    b.act(|app, window, cx| app.close_panel_tab(Files, window, cx));
    b.second();
    assert_eq!(told(&mut b).len(), 1, "once for both");
}

#[gpui_kit::test]
fn a_new_device_starts_with_the_arrangement_used_last(cx: &mut TestAppContext) {
    let mut last = Places::docked(&[Files, Scratch]);
    last.arrange(Terminal, Spot::Below).unwrap();
    let keep = json!({ "places": last, "width": 700., "height": 9. }).to_string();
    let mut b = Bunshn::new(cx);
    b.act(|app, _, _| app.settings.new_device = true);
    hear(&mut b, EphemeralEvent::TakesLayout);
    let ask = b.asked.try_recv().expect("asked");
    assert!(matches!(ask.req, Request::LastLayout));
    assert!(b.asked.try_recv().is_err(), "its own is not told before");
    ask.reply
        .try_send(Ok(Response::LastLayout(Some(keep))))
        .unwrap();
    b.cx.run_until_parked();
    assert_eq!(places(&mut b), last);
    b.act(|app, _, _| {
        assert_eq!(app.settings.panel_width, 700.);
        assert_eq!(app.settings.terminal_height, 300., "no height to keep");
    });
}

/// Draw the main window `w` px wide.
fn wide(b: &mut Bunshn, w: f32) {
    let mut cx = VisualTestContext::from_window(b.main, b.cx);
    cx.simulate_resize(size(px(w), px(900.)));
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

#[gpui_kit::test]
fn an_agent_never_covers_the_chat(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff]), cx);
    wide(&mut b, 1600.);
    b.act(|app, _, _| {
        app.settings.panel_max = true;
        app.hide_panel();
    });
    wide(&mut b, 1600.);
    asks(&mut b, &steps(r#"{"do":"open","tool":"files"}"#)).unwrap();
    wide(&mut b, 1600.);
    b.act(|app, _, _| assert!(app.side_seen(Strip::Dock) && !app.settings.panel_max));
    // The last tool is closed where the tools stand in the chat's place.
    wide(&mut b, 700.);
    b.act(|app, window, cx| {
        app.pick_tab(Files, window, cx);
        app.close_panel_tab(Files, window, cx);
        app.close_panel_tab(Diff, window, cx);
    });
    wide(&mut b, 700.);
    asks(&mut b, &steps(r#"{"do":"open","tool":"files"}"#)).unwrap();
    wide(&mut b, 700.);
    b.act(|app, _, _| assert!(!app.side_seen(Strip::Dock)));
}

#[gpui_kit::test]
fn an_agent_hides_nothing_that_the_user_types_in(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Scratch, Terminal]), cx);
    wide(&mut b, 1000.);
    b.act(|app, window, cx| {
        app.pick_tab(Scratch, window, cx);
        app.click_tool(Scratch, window, cx);
    });
    wide(&mut b, 1000.);
    let before = places(&mut b);
    // Two groups beside each other do not fit beside the chat.
    let split = r#"{"do":"move","tool":"terminal","to":"left","of":"scratchpad"}"#;
    let why = asks(&mut b, &steps(split)).unwrap_err();
    assert!(why.contains("the user is in Scratchpad"), "{why}");
    assert_eq!(places(&mut b), before);
    wide(&mut b, 1000.);
    b.act(|app, window, cx| {
        assert!(app.in_sight(Scratch));
        // The navigation has the keyboard, and would fold away.
        app.hide_panel();
        window.focus(&app.boards.nav, cx);
    });
    wide(&mut b, 1000.);
    let why = asks(&mut b, &steps(r#"{"do":"open","tool":"changes"}"#)).unwrap_err();
    assert!(why.contains("navigation"), "{why}");
    wide(&mut b, 1000.);
    b.act(|app, _, _| assert!(app.sidebar_shown));
}

#[gpui_kit::test]
fn tools_that_the_user_splits_stay_in_sight(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Files]), cx);
    wide(&mut b, 1000.);
    b.act(|app, window, cx| app.send_tool(Files, Spot::Split(Edge::Right, Diff), window, cx));
    wide(&mut b, 1000.);
    b.act(|app, _, _| assert!(app.in_sight(Files) && app.in_sight(Diff)));
}

#[gpui_kit::test]
fn undo_gives_the_chat_its_width_back(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Files]), cx);
    wide(&mut b, 1900.);
    b.act(|app, _, _| app.set_panel_width(400.));
    wide(&mut b, 1900.);
    let split = r#"{"do":"move","tool":"files","to":"right","of":"changes"}"#;
    asks(&mut b, &steps(split)).unwrap();
    wide(&mut b, 1900.);
    b.act(|app, _, _| assert!(app.panel_w > 700.));
    asks(&mut b, r#"{"undo":true}"#).unwrap();
    wide(&mut b, 1900.);
    b.act(|app, _, _| assert_eq!((app.settings.panel_width, app.panel_w), (400., 400.)));
}

#[gpui_kit::test]
fn the_terminals_shortcut_leaves_nothing_behind(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Session]), cx);
    wide(&mut b, 1600.);
    b.act(|app, _, _| app.hide_panel());
    let before = places(&mut b);
    b.act(|app, window, cx| app.toggle_terminal(window, cx));
    wide(&mut b, 1600.);
    b.act(|app, _, _| assert!(app.in_sight(Terminal)));
    b.act(|app, window, cx| app.toggle_terminal(window, cx));
    assert_eq!(places(&mut b), before);
}

#[gpui_kit::test]
fn a_new_device_asks_until_a_server_knows(cx: &mut TestAppContext) {
    let mut last = Places::docked(&[Files, Scratch]);
    last.arrange(Terminal, Spot::Below).unwrap();
    let keep = json!({ "places": last }).to_string();
    let mut b = Bunshn::new(cx);
    b.act(|app, _, _| app.settings.new_device = true);
    for known in [None, Some(keep)] {
        while b.asked.try_recv().is_ok() {}
        hear(&mut b, EphemeralEvent::TakesLayout);
        let ask = b.asked.try_recv().expect("asked");
        assert!(matches!(ask.req, Request::LastLayout), "{:?}", ask.req);
        ask.reply.try_send(Ok(Response::LastLayout(known))).unwrap();
        b.cx.run_until_parked();
        b.second();
    }
    assert_eq!(places(&mut b), last);
    b.act(|app, _, _| assert!(!app.settings.new_device));
}

// ---- by hand ------------------------------------------------------------------------------------

fn drag(b: &mut Bunshn, tab: &'static str, to: impl Fn(&mut VisualTestContext) -> Point<Pixels>) {
    let mut cx = at(b);
    let from = cx.debug_bounds(tab).expect(tab).center();
    let left = MouseButton::Left;
    cx.simulate_mouse_down(from, left, Default::default());
    cx.simulate_mouse_move(from + point(px(6.), px(6.)), left, Default::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let to = to(&mut cx);
    for _ in 0..2 {
        cx.simulate_mouse_move(to, left, Default::default());
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    cx.simulate_mouse_up(to, left, Default::default());
    cx.run_until_parked();
}

#[gpui_kit::test]
fn a_tab_is_dragged_to_a_group_an_edge_the_chat_and_out(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Files, Scratch]), cx);
    b.act(|app, _, _| {
        app.settings.panel_width = 700.;
        app.shells.clear();
    });
    let groups = |b: &mut Bunshn, strip| {
        let p = places(b);
        let all = p.tree(strip).map(|t| t.groups().len());
        (all.unwrap_or(0), p.tabs(strip))
    };
    // To the lower edge of the group.
    drag(&mut b, "tab-Files", |_| point(px(1250.), px(900.)));
    assert_eq!(groups(&mut b, Strip::Dock), (2, vec![Diff, Scratch, Files]));
    // Onto the other one's tabs.
    drag(&mut b, "tab-Scratchpad", |cx| {
        cx.debug_bounds("tab-Files").unwrap().center()
    });
    assert_eq!(groups(&mut b, Strip::Dock), (2, vec![Diff, Files, Scratch]));
    // Below the chat, where nothing stands yet.
    drag(&mut b, "tab-Scratchpad", |cx| {
        cx.debug_bounds("drop-below").unwrap().center()
    });
    assert_eq!(groups(&mut b, Strip::Below), (1, vec![Scratch]));
    // Out of the window.
    drag(&mut b, "tab-Files", |_| point(px(900.), px(-80.)));
    assert_eq!(places(&mut b).place(Files), Some(Strip::Own(Files)));
    assert_eq!(b.there(), [Strip::Own(Files)]);
}

#[gpui_kit::test]
fn f6_goes_through_the_window_and_ctrl_w_closes_the_tool(cx: &mut TestAppContext) {
    let mut p = Places::docked(&[Diff, Files]);
    p.arrange(Scratch, Spot::Below).unwrap();
    let mut b = Bunshn::with(p, cx);
    b.cx.update(|_, cx| crate::keymap::bind(&Default::default(), cx));
    let ring = |b: &mut Bunshn| {
        let mut cx = at(b);
        let there = cx.debug_bounds("ring").is_some();
        b.act(|app, _, _| app.boards.ring).filter(|_| there)
    };
    b.act(|app, window, cx| app.input.update(cx, |i, cx| i.focus(window, cx)));
    assert_eq!(ring(&mut b), None);
    use crate::sections::Section::{Chat, Nav, Tool};
    for want in [Tool(Scratch), Tool(Diff), Nav, Chat, Tool(Scratch)] {
        at(&mut b).simulate_keystrokes("f6");
        assert_eq!(ring(&mut b), Some(want));
    }
    for want in [Chat, Nav, Tool(Diff)] {
        at(&mut b).simulate_keystrokes("shift-f6");
        assert_eq!(ring(&mut b), Some(want));
    }
    at(&mut b).simulate_keystrokes(&crate::keymap::here("ctrl-w"));
    assert_eq!(places(&mut b).tabs(Strip::Dock), [Files]);
    // In the navigation the arrows choose a thread, and Enter opens it.
    at(&mut b).simulate_keystrokes("shift-f6");
    while b.act(|app, _, _| app.boards.ring) != Some(Nav) {
        at(&mut b).simulate_keystrokes("f6");
    }
    let other = b.act(|app, _, cx| {
        let all = app.nav_threads(cx);
        let at = all
            .iter()
            .position(|(_, t)| Some(t) == app.selected.as_ref());
        (at.unwrap() == 0, all[1 - at.unwrap()].1.clone())
    });
    at(&mut b).simulate_keystrokes(if other.0 { "down" } else { "up" });
    at(&mut b).simulate_keystrokes("enter");
    assert_eq!(b.act(|app, _, _| app.selected.clone()), Some(other.1));
}

#[gpui_kit::test]
fn a_narrow_window_shows_the_chat_or_the_tools(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Diff, Files]), cx);
    let small = |b: &mut Bunshn| {
        let mut cx = VisualTestContext::from_window(b.main, b.cx);
        cx.simulate_resize(size(px(700.), px(800.)));
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
        }
        cx
    };
    let seen = |b: &mut Bunshn| {
        small(b);
        b.act(|app, _, _| (app.sidebar_shown, app.side_seen(Strip::Dock)))
    };
    assert_eq!(seen(&mut b), (false, false));
    let mut cx = small(&mut b);
    let tools = cx.debug_bounds("switch-tools").expect("the switch");
    cx.simulate_click(tools.center(), Default::default());
    assert_eq!(seen(&mut b), (false, true));
    let mut cx = small(&mut b);
    let chat = cx.debug_bounds("switch-chat").expect("the switch");
    cx.simulate_click(chat.center(), Default::default());
    assert_eq!(seen(&mut b), (false, false));
    // An agent never turns from the chat, and its tool gets a dot.
    asks(&mut b, &steps(r#"{"do":"open","tool":"files"}"#)).unwrap();
    assert_eq!(seen(&mut b), (false, false));
    assert_eq!(b.dots(), [Files]);
    b.act(|app, window, cx| app.pick_tab(Files, window, cx));
    assert_eq!(seen(&mut b), (false, true));
    b.act(|app, window, cx| app.select(ThreadId("t2".into()), window, cx));
    assert_eq!(seen(&mut b), (false, false));
}

#[gpui_kit::test]
fn every_tool_opens_from_the_plus_and_says_something(cx: &mut TestAppContext) {
    let mut b = Bunshn::with(Places::docked(&[Session]), cx);
    for tool in [
        Diff, Files, Terminal, Thread, Scratch, Preview, Activity, Code,
    ] {
        b.act(|app, window, cx| {
            app.send_tool(tool, Spot::With(Session), window, cx);
            app.pick_tab(tool, window, cx);
        });
        b.serve();
        at(&mut b);
        assert!(b.act(|app, _, _| app.in_sight(tool)), "{tool:?}");
    }
    assert!(b.act(|app, window, _| app.term_focus.is_focused(window) || app.in_sight(Code)));
    // Closing them all leaves the chat alone.
    for tool in PanelTab::ALL {
        b.act(|app, window, cx| app.close_panel_tab(tool, window, cx));
        at(&mut b);
    }
    assert!(!b.act(|app, _, _| app.side_seen(Strip::Dock)));
    b.act(|app, window, cx| {
        app.input.update(cx, |i, cx| i.focus(window, cx));
        assert!(app.input.read(cx).focus_handle(cx).is_focused(window));
    });
}

#[test]
fn a_sentence_says_what_was_done() {
    let steps = [
        Step::Open(Tool::Files),
        Step::Move(Tool::Terminal, To::Split(Edge::Under, Tool::Changes)),
        Step::Set(Setting::WrapLines(true)),
    ];
    assert_eq!(
        sentence("The agent", &steps),
        "The agent opened Files, moved Terminal under Changes and turned line wrapping on."
    );
}
