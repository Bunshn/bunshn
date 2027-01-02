//! Settling the open thread: `/settle` in the message box, and the button under its last answer.

use bunshn_protocol::{
    CommandInfo, CommandKind, MessageTo, Request, Role, Thread, ThreadId, ThreadStatus, Unsent,
};
use gpui_kit::component::{
    Sizable as _, WindowExt as _, button::Button, notification::Notification,
};
use gpui_kit::*;

use crate::BunshnApp;
use crate::sidebar::icon;
use crate::timeline::Item;

/// `/settle` as the popup of commands lists it.
pub(crate) fn command() -> &'static CommandInfo {
    static SETTLE: std::sync::LazyLock<CommandInfo> = std::sync::LazyLock::new(|| CommandInfo {
        name: "settle".into(),
        description: Some("Done with this thread".into()),
        kind: CommandKind::Command,
        text: "/settle".into(),
    });
    &SETTLE
}

/// Why `t` cannot be settled, in one line. The same threads have no check mark on their row.
fn refusal(t: &Thread, main: bool) -> Option<&'static str> {
    if main {
        Some("A project's main thread cannot be settled")
    } else if t.projectless() && t.parent_id.is_none() {
        Some("The orchestrator cannot be settled")
    } else if t.archived {
        Some("An archived thread cannot be settled")
    } else if t.settled_at.is_some() {
        Some("This thread is settled already")
    } else {
        None
    }
}

impl BunshnApp {
    /// Settle or reopen a thread, whatever asked for it. With something still at work in what is
    /// settled, it asks first, and stops that.
    pub(crate) fn settle(
        &mut self,
        id: ThreadId,
        settled: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let stops = settled.then(|| self.settle_stops(&id)).flatten();
        let Some((all, title)) = stops else {
            return self.settle_now(id, settled, cx);
        };
        let stops = match all.len() {
            1 => "Settling stops it.",
            _ => "Settling stops them.",
        };
        let app = cx.entity();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let (app, id) = (app.clone(), id.clone());
            alert
                .title(title.clone())
                .description(stops)
                .confirm()
                .ok_text("Stop and settle")
                .cancel_text("Cancel")
                .on_ok(move |_, _, cx| {
                    app.update(cx, |app, cx| app.stop_and_settle(id.clone(), cx));
                    true
                })
        });
    }

    /// Settling first: the server then knows that what ends now is put away.
    fn stop_and_settle(&mut self, id: ThreadId, cx: &mut Context<Self>) {
        let stops = self.settle_stops(&id);
        self.settle_now(id, true, cx);
        for thread_id in stops.into_iter().flat_map(|(all, _)| all) {
            self.fire(Request::Interrupt { thread_id }, cx);
        }
    }

    /// Without asking. The server deletes the automations that work in what is settled: say so.
    pub(crate) fn settle_now(&mut self, id: ThreadId, settled: bool, cx: &mut Context<Self>) {
        // Noted before they go.
        let gone = match settled {
            true => self.ends_with(&id),
            false => Vec::new(),
        };
        let req = Request::SettleThread {
            thread_id: id.clone(),
            settled,
        };
        if gone.is_empty() {
            return self.fire(req, cx);
        }
        self.request(req, cx, move |app, r, cx| {
            match r {
                Some(Ok(_)) => app.automations_gone(id, gone),
                Some(Err(e)) => app.error = Some(e),
                None => {}
            }
            cx.notify();
        });
    }

    /// The thread `id` and what is settled with it.
    fn settled_with(&self, id: &ThreadId) -> Vec<&Thread> {
        let mut all = bunshn_protocol::settled_with(
            &self.threads,
            bunshn_protocol::one_main(&self.projects),
            id,
        );
        all.retain(|t| !t.archived);
        all
    }

    /// Those of them that settling stops, and how many work or wait for the user.
    fn settle_stops(&self, id: &ThreadId) -> Option<(Vec<ThreadId>, String)> {
        let mut all = self.settled_with(id);
        // What the thread itself asks is in front of who settles it.
        all.retain(|t| match t.status {
            ThreadStatus::Working => true,
            ThreadStatus::NeedsYou => t.id != *id,
            ThreadStatus::Idle => false,
        });
        let count = |status| all.iter().filter(|t| t.status == status).count();
        let works = match count(ThreadStatus::Working) {
            0 => None,
            1 => Some("1 is still working".to_owned()),
            n => Some(format!("{n} are still working")),
        };
        let waits = match count(ThreadStatus::NeedsYou) {
            0 => None,
            1 => Some("1 waits for you".to_owned()),
            n => Some(format!("{n} wait for you")),
        };
        let says: Vec<String> = works.into_iter().chain(waits).collect();
        (!says.is_empty()).then(|| {
            let all = all.iter().map(|t| t.id.clone()).collect();
            (all, says.join(", "))
        })
    }

    fn settle_refusal(&self, t: &Thread) -> Option<&'static str> {
        let main = self.projects.iter().any(|p| p.default_thread_id == t.id);
        refusal(t, main)
    }

    /// `/settle` typed in a box. False when it goes the way of every message.
    pub(crate) fn send_settle(
        &mut self,
        u: &Unsent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        // The box alone: comments on lines are part of `u.text`.
        let typed = self.box_for(&u.to).map(|b| b.read(cx).value());
        if typed.is_none_or(|t| t.trim() != "/settle") {
            return false;
        }
        let thread = match &u.to {
            MessageTo::Thread(id) | MessageTo::Answer(id, _) => {
                self.threads.iter().find(|t| &t.id == id)
            }
            _ => None,
        };
        let why = match thread {
            _ if u.text != "/settle" || !u.files.is_empty() => {
                Some("Send or remove what is attached first")
            }
            Some(t) => self.settle_refusal(t),
            None => Some("Nothing to settle: this thread has not started"),
        };
        match (why, thread.map(|t| t.id.clone())) {
            (None, Some(id)) => {
                self.put_typed(Unsent::nothing(u.to.clone()), window, cx);
                self.settle(id, true, window, cx);
            }
            (why, _) => {
                let why = why.unwrap_or_default();
                window.push_notification(Notification::info(why), cx);
            }
        }
        true
    }

    /// The open thread is finished, with all below it, has answered and can be settled.
    pub(crate) fn offers_settle(&self) -> bool {
        let Some(t) = self.selected_thread().filter(|_| self.draft.is_none()) else {
            return false;
        };
        let answered = |i: &Item| matches!(i, Item::Msg { role, .. } if *role == Role::Assistant);
        self.settle_refusal(t).is_none() && self.rests(t) && self.tl.items.iter().any(answered)
    }

    /// Neither it nor what is settled with it works or asks.
    pub(crate) fn rests(&self, t: &Thread) -> bool {
        t.status == ThreadStatus::Idle && !self.works_below(t)
    }

    /// A thread that is settled with `t` works or asks.
    fn works_below(&self, t: &Thread) -> bool {
        let all = self.settled_with(&t.id).into_iter();
        all.filter(|k| k.id != t.id)
            .any(|k| k.status != ThreadStatus::Idle)
    }

    pub(crate) fn render_settle(&self, cx: &mut Context<Self>) -> AnyElement {
        let button = Button::new("settle-here")
            .outline()
            .small()
            .icon(icon("check"))
            .label("Settle")
            .on_click(cx.listener(|app, _, window, cx| {
                if let Some(id) = app.selected.clone() {
                    app.settle(id, true, window, cx);
                }
            }));
        // A block around it, so it is only as wide as it says.
        div()
            .flex()
            .child(div().debug_selector(|| "settle-here".into()).child(button))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use bunshn_protocol::{MessageTo, Request, Role, ThreadId, ThreadStatus};
    use gpui_kit::{Entity, TestAppContext, VisualTestContext};

    use super::refusal;
    use crate::BunshnApp;
    use crate::drawn;
    use crate::settings::Density;
    use crate::timeline::Item;
    use crate::timeline::{Row, TimelineState};
    use gpui_kit::component::WindowExt as _;

    type Sent = async_channel::Receiver<crate::net::Cmd>;

    /// The app with the finished thread t1 open, which has answered, in a project whose main
    /// thread is another one.
    fn app(cx: &mut TestAppContext) -> (Entity<BunshnApp>, Sent, &mut VisualTestContext) {
        let (app, cx) = drawn::app(cx);
        let sent = set_up(&app, cx);
        (app, sent, cx)
    }

    fn set_up(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> Sent {
        let (net, sent) = async_channel::unbounded();
        app.update(cx, |app, cx| {
            let env = app.envs[0].cfg.id.clone();
            app.put_project(env, drawn::project("p", "main"));
            app.threads = vec![drawn::working(1)].into();
            app.threads[0].status = ThreadStatus::Idle;
            app.selected = Some(ThreadId("t1".into()));
            app.tl = TimelineState::default();
            let answer = Item::message(Role::Assistant, "Done.".into(), 1);
            app.tl.items.push(answer);
            app.envs[0].cmds = net;
            app.envs[0].status = crate::net::Status::Connected;
            cx.notify();
        });
        cx.run_until_parked();
        sent
    }

    /// The threads that the app asked the server to settle.
    fn settled(sent: &Sent) -> Vec<String> {
        let all = std::iter::from_fn(|| sent.try_recv().ok());
        all.filter_map(|c| {
            let found = match &c.req {
                Request::SettleThread {
                    thread_id,
                    settled: true,
                } => Some(thread_id.0.clone()),
                _ => None,
            };
            // Never answered, but not lost.
            std::mem::forget(c.reply);
            found
        })
        .collect()
    }

    fn button(app: &Entity<BunshnApp>, cx: &mut VisualTestContext) -> bool {
        cx.run_until_parked();
        app.update(cx, |app, _| {
            app.sync_timeline(false);
            app.tl_rows.iter().any(|r| r.row == Row::Settle)
        })
    }

    #[test]
    fn what_cannot_be_settled_says_why() {
        let t = drawn::working(1);
        assert_eq!(refusal(&t, false), None);
        assert!(refusal(&t, true).unwrap().contains("main thread"));
        let mut c = t.clone();
        c.settled_at = Some(1);
        assert!(refusal(&c, false).unwrap().contains("settled already"));
        c.archived = true;
        assert!(refusal(&c, false).unwrap().contains("archived"));
    }

    #[gpui_kit::test]
    fn slash_settle_settles_the_open_thread_and_sends_no_message(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        app.update_in(cx, |app, window, cx| {
            app.unsent.to = Some(MessageTo::Thread(ThreadId("t1".into())));
            app.input
                .update(cx, |i, cx| i.set_value("/settle", window, cx));
            app.send(window, cx);
        });
        assert_eq!(settled(&sent), ["t1"]);
        let left = app.update(cx, |app, cx| app.input.read(cx).value().to_string());
        assert_eq!(left, "");
    }

    #[gpui_kit::test]
    fn the_button_is_under_the_answer_of_a_finished_thread_only(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        assert!(button(&app, cx));
        let mut kid = drawn::working(2);
        kid.parent_id = Some(ThreadId("t1".into()));
        type Change = Box<dyn Fn(&mut BunshnApp)>;
        let not: [(&str, Change); 4] = [
            (
                "working",
                Box::new(|a| a.threads[0].status = ThreadStatus::Working),
            ),
            ("settled", Box::new(|a| a.threads[0].settled_at = Some(1))),
            (
                "works below",
                Box::new(move |a| a.threads.push(kid.clone())),
            ),
            ("no answer", Box::new(|a| a.tl.items.clear())),
        ];
        let before = app.update(cx, |app, _| app.threads[0].clone());
        for (why, change) in not {
            app.update(cx, |app, _| change(app));
            assert!(!button(&app, cx), "{why}");
            app.update(cx, |app, _| {
                app.threads = vec![before.clone()].into();
                if app.tl.items.is_empty() {
                    let answer = Item::message(Role::Assistant, "Done.".into(), 1);
                    app.tl.items.push(answer);
                }
            });
        }
        assert!(button(&app, cx));
        app.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        let at = cx.debug_bounds("settle-here").expect("drawn").center();
        cx.simulate_click(at, Default::default());
        assert_eq!(settled(&sent), ["t1"]);
    }

    /// The buttons of a row show as you point at it: one under the pointer that came for the
    /// number would settle a thread that works.
    #[gpui_kit::test]
    fn the_buttons_of_a_row_leave_its_count_free(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        for kids in [2, 120] {
            app.update(cx, |app, cx| {
                app.selected = None;
                app.threads = vec![drawn::working(1)].into();
                app.threads.extend((2..kids + 2).map(|n| {
                    let mut kid = drawn::working(n);
                    kid.parent_id = Some(ThreadId("t1".into()));
                    kid.status = bunshn_protocol::ThreadStatus::NeedsYou;
                    kid
                }));
                cx.notify();
            });
            cx.run_until_parked();
            let count = cx.debug_bounds("row-count-t1").expect("the count is drawn");
            cx.simulate_mouse_move(count.center(), None, Default::default());
            cx.run_until_parked();
            let acts = cx
                .debug_bounds("row-acts-t1")
                .expect("the buttons are drawn");
            assert!(acts.right() <= count.left(), "{kids}: {acts:?} {count:?}");
            cx.simulate_click(count.center(), Default::default());
            assert!(settled(&sent).is_empty(), "{kids}");
        }
    }

    /// What a thread is, where it runs, its title: in this order, each title below the last, also
    /// while the pointer is on one of them.
    #[gpui_kit::test]
    fn a_row_keeps_its_icons_before_its_title(cx: &mut TestAppContext) {
        let (app, _sent, cx) = app(cx);
        for density in [Density::Compact, Density::Comfortable] {
            app.update(cx, |app, cx| {
                app.settings.density = density;
                let mut main = drawn::working(2);
                main.id = ThreadId("main".into());
                main.branch = Some("feat/one".into());
                let mut pinned = drawn::working(3);
                pinned.pinned_at = Some(1);
                app.threads = vec![drawn::working(1), main, pinned].into();
                cx.notify();
            });
            cx.run_until_parked();
            let mut at = |what: &'static str| cx.debug_bounds(what).expect(what);
            let t1 = ["row-kind-t1", "row-host-t1", "row-title-t1"].map(&mut at);
            let main = ["row-kind-main", "row-host-main", "row-title-main"].map(&mut at);
            assert!(t1[0].right() < t1[1].left() && t1[1].right() < t1[2].left());
            assert_eq!(t1.map(|b| b.left()), main.map(|b| b.left()), "{density:?}");
            if density == Density::Comfortable {
                assert_eq!(at("row-line2-main").left(), main[2].left());
            }
            let pinned = ["row-kind-t3", "row-host-t3", "row-title-t3"].map(&mut at);
            assert_eq!(
                t1.map(|b| b.left()),
                pinned.map(|b| b.left()),
                "{density:?}"
            );
            for icon in &t1[..2] {
                cx.simulate_mouse_move(icon.center(), None, Default::default());
                cx.run_until_parked();
                let mut at = |what: &'static str| cx.debug_bounds(what).expect(what);
                let now = ["row-kind-t1", "row-host-t1", "row-title-t1"].map(&mut at);
                assert_eq!(now, t1, "{density:?}");
                assert!(at("row-acts-t1").left() > t1[1].right(), "{density:?}");
            }
        }
    }

    /// The title has all the room there is, the buttons are at its end, and a click in its middle
    /// opens the thread: with a pull request's number at the end of the row, and without.
    #[gpui_kit::test]
    fn a_click_in_the_middle_of_a_title_opens_the_thread(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        let long = "A title that is much longer than the list is wide, and then some";
        for (density, number) in [
            (Density::Compact, None),
            (Density::Compact, Some(7)),
            (Density::Compact, Some(138)),
            (Density::Compact, Some(12345)),
            (Density::Comfortable, Some(138)),
        ] {
            let at = format!("{density:?} {number:?}");
            app.update(cx, |app, cx| {
                app.settings.density = density;
                app.selected = None;
                let t = &mut app.threads[0];
                t.title = long.into();
                t.branch = Some(long.replace(' ', "-"));
                t.pr = number.map(|n| bunshn_protocol::PrInfo {
                    url: "https://example.com/1".into(),
                    number: Some(n),
                    state: bunshn_protocol::PrState::Open,
                    checks: None,
                });
                cx.notify();
            });
            cx.run_until_parked();
            let title = cx.debug_bounds("row-title-t1").expect("the title");
            let end = cx.debug_bounds("row-end-t1").expect("the end");
            assert_eq!(end.left() - title.right(), gpui_kit::px(6.), "{at}");
            cx.simulate_mouse_move(title.center(), None, Default::default());
            cx.run_until_parked();
            let acts = cx.debug_bounds("row-acts-t1").expect("the buttons");
            assert_eq!(acts.right(), title.right(), "{at}");
            assert!(acts.left() > title.center().x, "{at}: {acts:?} {title:?}");
            if density == Density::Comfortable {
                let line = cx.debug_bounds("row-line2-t1").expect("the line");
                let branch = cx.debug_bounds("row-branch-t1").expect("the branch");
                // Nothing but the badge of the pull request after it.
                let rest = line.right() - branch.right();
                assert!(rest < gpui_kit::px(55.), "{at}: {rest:?}");
            }
            cx.simulate_click(title.center(), Default::default());
            cx.run_until_parked();
            app.read_with(cx, |app, _| {
                assert_eq!(app.selected, Some(ThreadId("t1".into())), "{at}");
            });
            assert!(settled(&sent).is_empty(), "{at}");
        }
    }

    #[gpui_kit::test]
    fn a_click_on_the_first_icon_pins_and_unpins(cx: &mut TestAppContext) {
        let (app, sent, cx) = app(cx);
        for pinned in [false, true] {
            app.update(cx, |app, cx| {
                app.threads[0].pinned_at = pinned.then_some(1);
                cx.notify();
            });
            cx.run_until_parked();
            let pin = cx.debug_bounds("row-kind-t1").expect("the icon is drawn");
            cx.simulate_mouse_move(pin.center(), None, Default::default());
            cx.run_until_parked();
            cx.simulate_click(pin.center(), Default::default());
            let asked = std::iter::from_fn(|| sent.try_recv().ok()).find_map(|c| {
                let asked = match &c.req {
                    Request::PinThread { thread_id, pinned } => {
                        Some((thread_id.0.clone(), *pinned))
                    }
                    _ => None,
                };
                std::mem::forget(c.reply);
                asked
            });
            assert_eq!(asked, Some(("t1".into(), !pinned)));
        }
        // A project's main thread has no pin there: the click opens it.
        app.update(cx, |app, cx| {
            app.threads[0].id = ThreadId("main".into());
            cx.notify();
        });
        cx.run_until_parked();
        let icon = cx.debug_bounds("row-kind-main").expect("the icon is drawn");
        cx.simulate_click(icon.center(), Default::default());
        cx.run_until_parked();
        while let Ok(c) = sent.try_recv() {
            assert!(!matches!(c.req, Request::PinThread { .. }));
            std::mem::forget(c.reply);
        }
        app.read_with(cx, |app, _| {
            assert_eq!(app.selected, Some(ThreadId("main".into())));
        });
    }

    /// Nothing is settled over work that goes on without a word about it.
    #[gpui_kit::test]
    fn settling_what_still_works_asks_and_then_stops_it(cx: &mut TestAppContext) {
        // With the part of a window that dialogs need.
        let (app, cx) = drawn::main_window(cx);
        let sent = set_up(&app, cx);
        let asked = |sent: &Sent| -> Vec<String> {
            std::iter::from_fn(|| sent.try_recv().ok())
                .filter_map(|c| {
                    std::mem::forget(c.reply);
                    match c.req {
                        Request::SettleThread { thread_id, .. } => {
                            Some(format!("settle {}", thread_id.0))
                        }
                        Request::Interrupt { thread_id } => Some(format!("stop {}", thread_id.0)),
                        _ => None,
                    }
                })
                .collect()
        };
        app.update(cx, |app, _| {
            let mut kid = drawn::working(2);
            kid.parent_id = Some(ThreadId("t1".into()));
            app.threads.push(kid);
        });
        for (key, done) in [("escape", vec![]), ("enter", vec!["settle t1", "stop t2"])] {
            app.update_in(cx, |app, window, cx| {
                app.settle(ThreadId("t1".into()), true, window, cx)
            });
            cx.run_until_parked();
            assert!(cx.update(|w, cx| w.has_active_dialog(cx)), "{key}");
            assert!(asked(&sent).is_empty(), "{key}");
            cx.simulate_keystrokes(key);
            cx.run_until_parked();
            assert_eq!(asked(&sent), done, "{key}");
        }
    }

    /// A sub-thread that waits for the user would be put away with its question unseen.
    #[gpui_kit::test]
    fn settling_says_what_waits_for_the_user(cx: &mut TestAppContext) {
        use bunshn_protocol::ThreadStatus::{NeedsYou, Working};
        let (app, cx) = drawn::main_window(cx);
        let sent = set_up(&app, cx);
        for (kids, said) in [
            (vec![NeedsYou], "1 waits for you"),
            (vec![NeedsYou, NeedsYou], "2 wait for you"),
            (vec![Working], "1 is still working"),
            (
                vec![Working, NeedsYou],
                "1 is still working, 1 waits for you",
            ),
        ] {
            app.update_in(cx, |app, window, cx| {
                app.threads.truncate(1);
                for (n, status) in (2..).zip(kids) {
                    let mut kid = drawn::working(n);
                    (kid.parent_id, kid.status) = (Some(ThreadId("t1".into())), status);
                    app.threads.push(kid);
                }
                let says = app.settle_stops(&ThreadId("t1".into()));
                assert_eq!(says.map(|(_, says)| says).as_deref(), Some(said));
                app.settle(ThreadId("t1".into()), true, window, cx)
            });
            cx.run_until_parked();
            assert!(cx.update(|w, cx| w.has_active_dialog(cx)), "{said}");
            assert!(settled(&sent).is_empty(), "{said}");
            cx.simulate_keystrokes("escape");
            cx.run_until_parked();
        }
    }

    /// At the narrowest the list can be, a row with much at its end shows fewer buttons.
    #[gpui_kit::test]
    fn the_buttons_of_a_row_stay_inside_a_narrow_list(cx: &mut TestAppContext) {
        let (app, _sent, cx) = app(cx);
        app.update(cx, |app, cx| {
            app.selected = None;
            app.threads = vec![drawn::working(1)].into();
            app.threads.extend((2..122).map(|n| {
                let mut kid = drawn::working(n);
                kid.parent_id = Some(ThreadId("t1".into()));
                kid.status = bunshn_protocol::ThreadStatus::NeedsYou;
                kid
            }));
            cx.notify();
        });
        cx.run_until_parked();
        app.update_in(cx, |app, window, cx| {
            let shell = app.shells[&app.shell_key].clone();
            shell.update(cx, |s, cx| {
                s.resize_panel(0, gpui_kit::px(200.), window, cx)
            });
            cx.notify();
        });
        cx.run_until_parked();
        let row = cx.debug_bounds("row-t1").expect("the row is drawn");
        assert!(row.size.width <= gpui_kit::px(200.), "{row:?}");
        let acts = cx
            .debug_bounds("row-acts-t1")
            .expect("the buttons are drawn");
        assert!(
            acts.left() >= row.left() + gpui_kit::px(40.),
            "{acts:?} {row:?}"
        );
    }
}
